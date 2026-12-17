use bytes::Bytes;
use hitbox::Extractor;
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::query::{NameSelector, QueryConfig, QueryExtractor, ValueExtractor};
use hitbox_http::extractors::transform::Transform;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Empty;
use regex::bytes::Regex;

#[tokio::test]
async fn test_request_query_extractor_some() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?key=value")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().query("key");
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let query_part = key_parts.iter().find(|p| p.key() == "key").unwrap();
    assert_eq!(query_part.value_str(), Some("value"));
}

#[tokio::test]
async fn test_request_query_extractor_none() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?key=value")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().query("non-existent-key");
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    assert!(key_parts.is_empty());
}

#[tokio::test]
async fn test_request_query_extractor_multiple() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?cars[]=Saab&cars[]=Audi")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().query("cars");
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let car_parts: Vec<_> = key_parts.iter().filter(|p| p.key() == "cars").collect();
    assert_eq!(car_parts.len(), 2);
}

#[tokio::test]
async fn test_request_query_extractor_from_string() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?page=5")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().query(String::from("page"));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let page_part = key_parts.iter().find(|p| p.key() == "page").unwrap();
    assert_eq!(page_part.value_str(), Some("5"));
}

#[tokio::test]
async fn test_request_query_extractor_starts_with() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?filter_name=alice&filter_role=admin&page=1")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor =
        NeutralExtractor::new().query(QueryConfig::name(NameSelector::starts("filter_")));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    // Should match filter_name and filter_role, not page
    assert_eq!(key_parts.len(), 2);
    assert!(key_parts.iter().any(|p| p.key() == "filter_name"));
    assert!(key_parts.iter().any(|p| p.key() == "filter_role"));
}

#[tokio::test]
async fn test_request_query_extractor_with_regex_value() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?version=v3.2.1")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().query(
        QueryConfig::name(NameSelector::exact("version"))
            .value(ValueExtractor::Regex(Regex::new(r"v(\d+)").unwrap())),
    );
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let version_part = key_parts.iter().find(|p| p.key() == "version").unwrap();
    assert_eq!(version_part.value_str(), Some("3"));
}

#[tokio::test]
async fn test_request_query_extractor_with_transform() {
    let uri = http::uri::Uri::builder()
        .path_and_query("/test-path?search=HeLLo")
        .build()
        .unwrap();
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new()
        .query(QueryConfig::name(NameSelector::exact("search")).transform(Transform::Lowercase));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let search_part = key_parts.iter().find(|p| p.key() == "search").unwrap();
    assert_eq!(search_part.value_str(), Some("hello"));
}

/// The key parts that `extractor` gives for a request with `uri`, as `(name, value)`.
async fn key_parts_of<E>(uri: &str, extractor: E) -> Vec<(String, Option<String>)>
where
    E: Extractor<Subject = CacheableHttpRequest<Empty<Bytes>>>,
{
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let parts = extractor
        .get(CacheableHttpRequest::from_request(request))
        .await
        .expect("the query has a key");
    let (_subject, cache_key) = parts.into_cache_key();
    cache_key
        .parts()
        .map(|part| (part.key().to_owned(), part.value_str().map(str::to_owned)))
        .collect()
}

fn part(name: &str, value: &str) -> (String, Option<String>) {
    (name.to_owned(), Some(value.to_owned()))
}

#[tokio::test]
async fn test_request_query_extractor_repeated_parameter() {
    let extractor = || NeutralExtractor::new().query("cars");
    let expected = vec![part("cars", "Saab"), part("cars", "Audi")];

    // The three list forms give the same parts, in the order of the query
    for uri in [
        "/test-path?cars=Saab&cars=Audi",
        "/test-path?cars[]=Saab&cars[]=Audi",
        "/test-path?cars%5B%5D=Saab&cars%5B%5D=Audi",
    ] {
        assert_eq!(key_parts_of(uri, extractor()).await, expected, "{uri}");
    }
}

#[tokio::test]
async fn test_request_query_extractor_nested_parameter_by_full_name() {
    let extractor = NeutralExtractor::new().query("page[number]");

    let parts = key_parts_of("/test-path?page[number]=2&page[size]=10", extractor).await;

    assert_eq!(parts, vec![part("page[number]", "2")]);
}

#[tokio::test]
async fn test_request_query_extractor_nested_parameters_by_prefix() {
    let extractor = NeutralExtractor::new().query(QueryConfig::name(NameSelector::starts("page[")));

    let parts = key_parts_of("/test-path?page[size]=10&q=rust&page[number]=2", extractor).await;

    // Sorted by name
    assert_eq!(
        parts,
        vec![part("page[number]", "2"), part("page[size]", "10")]
    );
}

#[tokio::test]
async fn test_request_query_extractor_prefix_keeps_the_order_of_repeated_values() {
    let extractor = || NeutralExtractor::new().query(QueryConfig::name(NameSelector::starts("ta")));

    // Names are sorted; the values of one name stay in the order of the query
    assert_eq!(
        key_parts_of("/test-path?tag=b&tab=x&tag=a", extractor()).await,
        vec![part("tab", "x"), part("tag", "b"), part("tag", "a")]
    );
    assert_eq!(
        key_parts_of("/test-path?tag=a&tab=x&tag=b", extractor()).await,
        vec![part("tab", "x"), part("tag", "a"), part("tag", "b")]
    );
}

#[tokio::test]
async fn test_request_query_extractor_encoded_separators_do_not_merge_keys() {
    let extractor = || NeutralExtractor::new().query("a");

    // `%26` and `%3D` are text of the value, not a second `a` parameter
    assert_eq!(
        key_parts_of("/test-path?a=1%26a%3D2", extractor()).await,
        vec![part("a", "1&a=2")]
    );
    assert_eq!(
        key_parts_of("/test-path?a=1&a=2", extractor()).await,
        vec![part("a", "1"), part("a", "2")]
    );
}

#[tokio::test]
async fn test_request_query_extractor_other_parameters_do_not_hide_the_selected_one() {
    // The parser before this one read none of these queries, or read them as an
    // empty map, so each request got the key of `/search` without a query
    for uri in [
        "/search?q=rust&page[number]=2",
        "/search?q=rust&tag=a&tag=b",
        "/search?q=rust&[]",
        "/search?[]=x&q=rust",
    ] {
        let extractor = NeutralExtractor::new().query("q");
        assert_eq!(
            key_parts_of(uri, extractor).await,
            vec![part("q", "rust")],
            "{uri}"
        );
    }
}

#[tokio::test]
async fn test_request_query_extractor_decodes_the_value() {
    let extractor = NeutralExtractor::new().query("q");

    let parts = key_parts_of("/search?q=caf%C3%A9+au+lait", extractor).await;

    assert_eq!(parts, vec![part("q", "café au lait")]);
}

#[tokio::test]
async fn test_request_query_extractor_regex_miss_rejects_the_key() {
    // Dropping `beta` would give these requests the key of `?v=v1`, while an
    // upstream that reads the last value sees `beta`
    let exact = || {
        NeutralExtractor::new().query(
            QueryConfig::name(NameSelector::exact("v"))
                .value(ValueExtractor::Regex(Regex::new(r"^v([0-9]+)$").unwrap())),
        )
    };
    let prefix = || {
        NeutralExtractor::new().query(
            QueryConfig::name(NameSelector::starts("v"))
                .value(ValueExtractor::Regex(Regex::new(r"^v([0-9]+)$").unwrap())),
        )
    };
    for uri in ["/p?v=v1&v=beta", "/p?v=beta&v=v1", "/p?v=beta"] {
        for extractor in [exact(), prefix()] {
            let request = Request::builder()
                .uri(uri)
                .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
                .unwrap();
            let (_request, rejection) = extractor
                .get(CacheableHttpRequest::from_request(request))
                .await
                .expect_err("a value the regex does not match has no key")
                .into_parts();
            assert_eq!(rejection.source(), "query", "{uri}");
        }
    }

    // A matching value and an absent parameter still give a key
    assert_eq!(key_parts_of("/p?v=v1", exact()).await, [part("v", "1")]);
    assert!(key_parts_of("/p?other=1", exact()).await.is_empty());
}
