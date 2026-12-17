use bytes::Bytes;
use hitbox::{Extractor, ExtractorRejection};
use hitbox_http::extractors::{NeutralExtractor, PathConfig, path::PathExtractor};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Empty;
use regex::Regex;

#[tokio::test]
async fn test_request_path_extractor_some() {
    let request = Request::builder()
        .uri("/users/42/books/24/")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().path("/users/{user_id}/books/{book_id}/");
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let user_part = key_parts.iter().find(|p| p.key() == "user_id").unwrap();
    assert_eq!(user_part.value_str(), Some("42"));
    let book_part = key_parts.iter().find(|p| p.key() == "book_id").unwrap();
    assert_eq!(book_part.value_str(), Some("24"));
}

#[tokio::test]
async fn test_request_path_extractor_from_owned_string_ref() {
    let request = Request::builder()
        .uri("/api/v2/items")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let pattern = String::from("/api/{version}/items");
    let extractor = NeutralExtractor::new().path(&pattern);
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let version_part = key_parts.iter().find(|p| p.key() == "version").unwrap();
    assert_eq!(version_part.value_str(), Some("v2"));
}

// --- Regular expressions ---

async fn regex_key(regex: &str, path: &str) -> Vec<(String, Option<String>)> {
    let request = Request::builder()
        .uri(path)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().path(PathConfig::regex(Regex::new(regex).unwrap()));
    let (_subject, cache_key) = extractor.get(request).await.unwrap().into_cache_key();
    cache_key
        .parts()
        .map(|part| (part.key().to_owned(), part.value_str().map(str::to_owned)))
        .collect()
}

fn part(key: &str, value: Option<&str>) -> (String, Option<String>) {
    (key.to_owned(), value.map(str::to_owned))
}

#[tokio::test]
async fn test_path_regex_named_groups_become_key_parts() {
    let regex = r"^/users/(?P<user_id>\d+)/posts/(?P<post_id>\d+)$";

    assert_eq!(
        regex_key(regex, "/users/42/posts/7").await,
        vec![part("user_id", Some("42")), part("post_id", Some("7"))]
    );
}

/// The rejection of a path that does not match the extractor.
async fn rejection(config: PathConfig, path: &str) -> ExtractorRejection {
    let request = Request::builder()
        .uri(path)
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let rejected = NeutralExtractor::new()
        .path(config)
        .get(request)
        .await
        .expect_err("a path that does not match has no key");
    let (request, rejection) = rejected.into_parts();
    // The request comes back for the upstream
    assert_eq!(request.into_request().uri().path(), path);
    rejection
}

#[tokio::test]
async fn test_path_regex_that_does_not_match_rejects_the_key() {
    let regex = r"^/users/(?P<user_id>\d+)/posts/(?P<post_id>\d+)$";

    // Without its parts, the key of every path that misses would be one key
    let rejection = rejection(
        PathConfig::regex(Regex::new(regex).unwrap()),
        "/users/alice/posts/7",
    )
    .await;
    assert_eq!(rejection.source(), "path");
    assert_eq!(
        rejection.message(),
        format!("the request path does not match the path regex `{regex}`")
    );
}

#[tokio::test]
async fn test_path_pattern_that_does_not_match_rejects_the_key() {
    let rejection = rejection(PathConfig::pattern("/users/{user_id}"), "/users/42/posts").await;
    assert_eq!(rejection.source(), "path");
    assert_eq!(
        rejection.message(),
        "the request path does not match the path pattern `/users/{user_id}`"
    );
}

#[tokio::test]
async fn test_path_pattern_without_captures_that_matches_adds_no_parts() {
    let request = Request::builder()
        .uri("/health")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let parts = NeutralExtractor::new()
        .path("/health")
        .get(request)
        .await
        .expect("a matching path is keyed");
    let (_subject, cache_key) = parts.into_cache_key();
    assert_eq!(cache_key.parts().count(), 0);
}

#[tokio::test]
async fn test_path_regex_group_without_a_match_has_no_value() {
    let regex = r"^/users/(?P<user_id>\d+)(?:/posts/(?P<post_id>\d+))?$";

    assert_eq!(
        regex_key(regex, "/users/42").await,
        vec![part("user_id", Some("42")), part("post_id", None)]
    );
}

#[tokio::test]
async fn test_path_regex_ignores_groups_without_a_name() {
    let regex = r"^/(v\d+)/users/(?P<user_id>\d+)$";

    assert_eq!(
        regex_key(regex, "/v2/users/42").await,
        vec![part("user_id", Some("42"))]
    );
}

#[tokio::test]
async fn test_path_regex_is_searched_for_anywhere_in_the_path() {
    assert_eq!(
        regex_key(r"/users/(?P<user_id>\d+)", "/api/v1/users/42/posts").await,
        vec![part("user_id", Some("42"))]
    );
}

#[test]
fn test_path_regex_without_a_named_group_is_rejected() {
    let error = PathConfig::try_regex(Regex::new(r"^/users/(\d+)$").unwrap()).unwrap_err();

    assert_eq!(error.regex(), r"^/users/(\d+)$");
    assert_eq!(
        error.to_string(),
        "invalid path extractor regex `^/users/(\\d+)$`: it has no named capture group; \
         name each part of the key, as in `(?P<id>\\d+)`"
    );
}
