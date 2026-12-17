//! Tags from the request extractors: the text that a user types to invalidate.

use bytes::Bytes;
use hitbox::Extractor;
use hitbox::tag::{CacheTag, ExtractorExt, TagExtractor};
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::body::{BodyConfig, BodyExtractor};
use hitbox_http::extractors::path::PathExtractor;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Full;

fn request(body: &'static [u8]) -> CacheableHttpRequest<Full<Bytes>> {
    let request = Request::builder()
        .uri("/users/u42")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body,
        ))))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

/// The tags of a jq expression, or the source of the rejection.
async fn jq_tags(expression: &str, body: &'static [u8]) -> Result<Vec<String>, String> {
    let extractor = NeutralExtractor::new()
        .body(BodyConfig::new().jq(expression).unwrap())
        .into_tag_extractor();
    match extractor.extract_tags(request(body)).await {
        Ok((_, tags)) => Ok(tags.iter().map(CacheTag::to_string).collect()),
        Err(rejected) => Err(rejected.into_parts().1.source().to_owned()),
    }
}

#[tokio::test]
async fn a_jq_string_gives_the_tag_of_the_path_extractor() {
    let from_path = NeutralExtractor::new()
        .path("/users/{user_id}")
        .into_tag_extractor();
    let (_, path_tags) = from_path.extract_tags(request(b"")).await.unwrap();
    assert_eq!(path_tags, [CacheTag::new("user_id=u42")]);

    let tags = jq_tags("{user_id: .user}", br#"{"user":"u42"}"#).await;
    assert_eq!(tags.unwrap(), ["user_id=u42"]);
}

#[tokio::test]
async fn only_a_string_itself_loses_its_quotes() {
    for (body, tag) in [
        (&br#"{"v":"42"}"#[..], "v=42"),
        (br#"{"v":42}"#, "v=42"),
        (br#"{"v":true}"#, "v=true"),
        (br#"{"v":null}"#, "v"),
        (br#"{"v":""}"#, "v="),
        // The text of the string, not of its JSON
        (br#"{"v":"a\"b\\c\nd"}"#, "v=a\"b\\c\nd"),
        (br#"{"v":"\"42\""}"#, "v=\"42\""),
        // An array or an object has no other text than its JSON
        (br#"{"v":["a","b"]}"#, r#"v=["a","b"]"#),
        (br#"{"v":{"a":"b"}}"#, r#"v={"a":"b"}"#),
    ] {
        assert_eq!(jq_tags("{v}", body).await.unwrap(), [tag]);
    }
    let many = jq_tags(".ids", br#"{"ids":["a",1,"b"]}"#).await;
    assert_eq!(many.unwrap(), ["body=a", "body=1", "body=b"]);
}

#[tokio::test]
async fn a_jq_string_that_is_not_utf8_rejects_the_tags() {
    let tags = jq_tags("{v}", b"{\"v\":\"\xff\"}").await;
    assert_eq!(tags.unwrap_err(), "tag");
}

/// The tags of other extractors in a chain keep their place, also next to a jq string.
#[tokio::test]
async fn tags_of_a_chain_keep_their_order_and_text() {
    let chain = NeutralExtractor::new()
        .path("/users/{user_id}")
        .body(BodyConfig::new().jq("{n: .n, team: .team}").unwrap())
        .path("/{kind}/{id}")
        .into_tag_extractor();
    let (_, tags) = chain
        .extract_tags(request(br#"{"n":1,"team":"a"}"#))
        .await
        .unwrap();
    let tags: Vec<_> = tags.iter().map(CacheTag::as_str).collect();
    assert_eq!(
        tags,
        ["user_id=u42", "n=1", "team=a", "kind=users", "id=u42"]
    );
}

/// The key keeps the JSON type: a string and a number never share an entry.
#[tokio::test]
async fn the_key_of_a_jq_string_keeps_its_quotes() {
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq("{v}").unwrap());
    let mut keys = Vec::new();
    for body in [&br#"{"v":"42"}"#[..], br#"{"v":42}"#] {
        let parts = extractor.get(request(body)).await.unwrap();
        keys.push(parts.into_cache_key().1.to_string());
    }
    assert_eq!(keys, [r#"v="42""#, "v=42"]);
}
