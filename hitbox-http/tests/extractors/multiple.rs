use bytes::Bytes;
use hitbox::{CacheKey, Extractor};
use hitbox_http::extractors::{
    MethodConfig, NeutralExtractor, header::HeaderExtractor, method::MethodExtractor,
    path::PathExtractor, query::QueryExtractor,
};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::{Method, Request};
use http_body_util::Empty;

#[tokio::test]
async fn test_request_multiple_extractor_some() {
    let request = Request::builder()
        .uri("/users/42/books/24/")
        .method(Method::PUT)
        .header("X-test", "x-test-value")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new()
        .path("/users/{user_id}/books/{book_id}/")
        .method(MethodConfig::new())
        .header("x-test".to_owned());
    let parts = extractor.get(request).await.unwrap();
    dbg!(parts);
}

/// Each extractor's parts stay in their own group, so parts with one name from
/// two extractors cannot move from one to the other.
#[tokio::test]
async fn test_extractor_boundaries_keep_keys_apart() {
    async fn key(header: &[&'static str], uri: &str) -> CacheKey {
        let mut request = Request::builder().uri(uri);
        for value in header {
            request = request.header("x-format", *value);
        }
        let request = request
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let extractor = NeutralExtractor::new().header("x-format").query("x-format");
        let (_subject, key) = extractor.get(request).await.unwrap().into_cache_key();
        key
    }

    // header [json, xml] + query [] and header [json] + query [xml] have the same
    // parts in the same order
    let both_in_header = key(&["json", "xml"], "/items").await;
    let split = key(&["json"], "/items?x-format=xml").await;
    assert!(both_in_header.parts().eq(split.parts()));
    assert_ne!(both_in_header, split);
}
