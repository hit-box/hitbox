use bytes::Bytes;
use hitbox::Extractor;
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::header::{
    HeaderConfig, HeaderExtractor, NameSelector, ValueExtractor,
};
use hitbox_http::extractors::transform::Transform;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::{HeaderValue, Request};
use http_body_util::Empty;
use regex::Regex;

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
    assert_eq!(header_part.value(), Some("test-value"));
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
    assert_eq!(header_part.value(), Some("secret123"));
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
    let extractor =
        NeutralExtractor::new().header(HeaderConfig::name(NameSelector::starts("x-custom")));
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
    let extractor =
        NeutralExtractor::new().header(HeaderConfig::name(NameSelector::exact("accept")).value(
            ValueExtractor::Regex(regex::Regex::new(r"version=(\d+)").unwrap()),
        ));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let accept_part = key_parts.iter().find(|p| p.key() == "accept").unwrap();
    assert_eq!(accept_part.value(), Some("3"));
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
    assert_eq!(token_part.value(), Some("abcdef"));
}

// --- Values with bytes outside ASCII (`obs-text`, RFC 9110 section 5.5) ---

async fn header_key<E>(value: Option<&'static [u8]>, config: E) -> Option<String>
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
        .and_then(|p| p.value().map(str::to_owned))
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
async fn test_non_ascii_header_value_has_one_character_per_byte() {
    // 0xE9 is not UTF-8 on its own. The key part holds U+00E9 for it
    let value = header_key(Some(b"caf\xe9"), "x-tenant").await;
    assert_eq!(value.as_deref(), Some("caf\u{e9}"));

    // An ASCII value that looks like an escape of the same byte stays different
    let ascii = header_key(Some(b"caf%E9"), "x-tenant").await;
    assert_eq!(ascii.as_deref(), Some("caf%E9"));
}

#[tokio::test]
async fn test_non_ascii_header_value_with_regex_and_transforms() {
    let config = HeaderConfig::new(
        NameSelector::Exact("x-tenant".to_owned()),
        ValueExtractor::Regex(Regex::new(r"^id=(.+)$").unwrap()),
        vec![Transform::Truncate(2)],
    );
    let value = header_key(Some(b"id=\xff\xfe\xfd"), config).await;
    assert_eq!(value.as_deref(), Some("\u{ff}\u{fe}"));
}
