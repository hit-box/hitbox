use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use hitbox::Extractor;
use hitbox_http::extractors::body::{
    BodyConfig, BodyExtraction, BodyExtractor, IntoBodyExtraction, JqExpression, RegexExtraction,
    Transforms,
};
use hitbox_http::extractors::transform::Transform;
use hitbox_http::extractors::{MethodConfig, NeutralExtractor, method::MethodExtractor};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Full;
use regex::bytes::Regex;
use tokio::runtime::Builder;

// --- BodyConfig builder tests ---

#[test]
fn test_body_config_hash() {
    let config = BodyConfig::new().hash();
    assert!(matches!(config.into_extraction(), BodyExtraction::Hash));

    // key is accepted but ignored for hash mode
    let config = BodyConfig::new().key("custom-key").hash();
    assert!(matches!(config.into_extraction(), BodyExtraction::Hash));
}

#[test]
fn test_body_config_jq() {
    let config = BodyConfig::new().jq(".field").unwrap();
    assert!(matches!(config.into_extraction(), BodyExtraction::Jq(_)));

    assert!(BodyConfig::new().jq("invalid jq [[[").is_err());
}

#[test]
fn test_body_config_regex() {
    // basic
    let config = BodyConfig::new().regex(r"(\w+)").unwrap();
    assert!(matches!(config.into_extraction(), BodyExtraction::Regex(_)));

    // invalid
    assert!(BodyConfig::new().regex(r"(invalid[").is_err());

    // global flag
    let config = BodyConfig::new().regex(r"(\w+)").unwrap().global();
    match config.into_extraction() {
        BodyExtraction::Regex(r) => assert!(r.global),
        _ => panic!("Expected Regex extraction"),
    }

    // with key
    let config = BodyConfig::new().key("token").regex(r"(\w+)").unwrap();
    match config.into_extraction() {
        BodyExtraction::Regex(r) => assert_eq!(r.key, Some("token".to_string())),
        _ => panic!("Expected Regex extraction"),
    }

    // with transforms (builder)
    let config = BodyConfig::new()
        .transforms(Transforms::builder().full(Transform::Hash))
        .regex(r"(\w+)")
        .unwrap();
    match config.into_extraction() {
        BodyExtraction::Regex(r) => assert!(matches!(r.transforms, Transforms::FullBody(_))),
        _ => panic!("Expected Regex extraction"),
    }

    // with per-key transforms (builder)
    let config = BodyConfig::new()
        .transforms(
            Transforms::builder()
                .key("user", Transform::Lowercase)
                .key("token", Transform::Hash),
        )
        .regex(r"(?P<user>\w+):(?P<token>\w+)")
        .unwrap();
    match config.into_extraction() {
        BodyExtraction::Regex(r) => assert!(matches!(r.transforms, Transforms::PerKey(_))),
        _ => panic!("Expected Regex extraction"),
    }
}

#[test]
fn test_body_config_default() {
    let _config: BodyConfig<_> = Default::default();
}

#[test]
fn test_jq_expression_debug_shows_source() {
    let jq = JqExpression::compile(".field").unwrap();
    let debug = format!("{:?}", jq);
    assert_eq!(debug, r#"JqExpression(".field")"#);
}

// --- Body extractor with hash mode ---

#[tokio::test]
async fn test_body_extractor_hash_mode() {
    let json_body = r#"{"user":"alice"}"#;
    let body = Full::new(Bytes::from(json_body));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new()
        .method(MethodConfig::new())
        .body(BodyConfig::new().hash());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    assert_eq!(
        body_part.value_str(),
        Some("a5cd97f8496e61268797de605913bd8a29ac3af68ec6af1bea67fdb50c2c0ebf")
    );
}

// --- Body extractor with jq mode ---

#[tokio::test]
async fn test_body_extractor_jq_mode() {
    let json_body = r#"{"user":"alice","age":30}"#;
    let body = Full::new(Bytes::from(json_body));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".user").unwrap());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    assert_eq!(body_part.value_str(), Some(r#""alice""#));
}

#[tokio::test]
async fn test_body_extractor_jq_mode_object_result() {
    let json_body = r#"{"user":{"name":"alice","role":"admin"}}"#;
    let body = Full::new(Bytes::from(json_body));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".user").unwrap());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    assert!(key_parts.iter().any(|p| p.key() == "name"));
    assert!(key_parts.iter().any(|p| p.key() == "role"));
}

#[tokio::test]
async fn test_body_extractor_jq_mode_edge_cases() {
    // Invalid JSON falls back to hash
    let body = Full::new(Bytes::from("not-json"));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".field").unwrap());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    assert!(body_part.value_str().is_some());

    // Null result
    let body = Full::new(Bytes::from(r#"{"field":null}"#));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".field").unwrap());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    assert!(body_part.value_str().is_none());

    // Bool result
    let body = Full::new(Bytes::from(r#"{"active":true}"#));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".active").unwrap());
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    assert_eq!(body_part.value_str(), Some("true"));
}

// --- Body extractor jq hash for various types ---

#[tokio::test]
async fn test_body_extractor_jq_hash_types() {
    for json in [
        r#"{"val":3.14}"#,
        r#"{"val":true}"#,
        r#"{"val":null}"#,
        r#"{"val":42}"#,
    ] {
        let body = Full::new(Bytes::from(json));
        let request = Request::builder()
            .body(BufferedBody::Passthrough(body))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(".val | hash").unwrap());
        let parts = extractor.get(request).await.unwrap();
        let (_subject, cache_key) = parts.into_cache_key();
        let key_parts: Vec<_> = cache_key.parts().collect();
        let body_part = key_parts
            .iter()
            .find(|p| p.key() == "body")
            .unwrap_or_else(|| panic!("missing body part for {json}"));
        assert!(body_part.value_str().is_some(), "expected Some for {json}");
    }
}

// --- Body extractor with regex mode ---

#[tokio::test]
async fn test_body_extractor_regex_mode_single_match() {
    let body_text = "order_id: ABC123, status: shipped";
    let body = Full::new(Bytes::from(body_text));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(
        BodyConfig::new()
            .key("order")
            .regex(r"order_id: (\w+)")
            .unwrap(),
    );
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let order_part = key_parts.iter().find(|p| p.key() == "order").unwrap();
    assert_eq!(order_part.value_str(), Some("ABC123"));
}

#[tokio::test]
async fn test_body_extractor_regex_mode_global() {
    let body_text = "id=100 id=200 id=300";
    let body = Full::new(Bytes::from(body_text));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(
        BodyConfig::new()
            .key("id")
            .regex(r"id=(\d+)")
            .unwrap()
            .global(),
    );
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let id_parts: Vec<_> = key_parts.iter().filter(|p| p.key() == "id").collect();
    assert_eq!(id_parts.len(), 3);
}

#[tokio::test]
async fn test_body_extractor_regex_mode_named_groups() {
    let body_text = "user: alice, role: admin";
    let body = Full::new(Bytes::from(body_text));
    let request = Request::builder()
        .body(BufferedBody::Passthrough(body))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extraction = BodyExtraction::Regex(RegexExtraction {
        regex: Regex::new(r"user: (?P<user>\w+), role: (?P<role>\w+)").unwrap(),
        key: None,
        global: false,
        transforms: Transforms::None,
    });
    let extractor = NeutralExtractor::new().body(extraction);
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    assert!(key_parts.iter().any(|p| p.key() == "user"));
    assert!(key_parts.iter().any(|p| p.key() == "role"));
}

// --- Bodies that are not UTF-8 ---

async fn body_key(body: &'static [u8], config: impl IntoBodyExtraction) -> String {
    let request = Request::builder()
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body,
        ))))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(config);
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let body_part = key_parts.iter().find(|p| p.key() == "body").unwrap();
    body_part.value_str().unwrap().to_owned()
}

async fn body_hash(body: &'static [u8]) -> String {
    body_key(body, BodyConfig::new().hash()).await
}

#[tokio::test]
async fn test_body_hash_tells_binary_bodies_apart() {
    assert_ne!(body_hash(b"\xff").await, body_hash(b"\xfe").await);
    assert_ne!(
        body_hash(b"id=\x80\x01").await,
        body_hash(b"id=\x81\x01").await
    );
}

/// A jq extractor falls back to the hash of the body when the body is not JSON.
#[tokio::test]
async fn test_jq_fallback_hash_tells_binary_bodies_apart() {
    let key = |body| body_key(body, BodyConfig::new().jq(".id").unwrap());
    assert_ne!(key(b"\xff").await, key(b"\xfe").await);
}

/// The value of the key part `name`, as bytes.
async fn body_value(
    body: &'static [u8],
    config: impl IntoBodyExtraction,
    name: &str,
) -> Option<Vec<u8>> {
    let request = Request::builder()
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body,
        ))))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let parts = NeutralExtractor::new()
        .body(config)
        .get(request)
        .await
        .unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    cache_key
        .parts()
        .find(|part| part.key() == name)
        .and_then(|part| part.value().map(<[u8]>::to_vec))
}

/// A JSON string that is not UTF-8 keeps its bytes inside the quotes: a lossy
/// reading would give both bodies one key.
#[tokio::test]
async fn test_jq_string_that_is_not_utf8_keeps_its_bytes() {
    let value = |body| body_value(body, BodyConfig::new().jq(".id").unwrap(), "body");
    assert_eq!(
        value(b"{\"id\":\"\xff\"}").await.as_deref(),
        Some(&b"\"\xff\""[..])
    );
    assert_eq!(
        value(b"{\"id\":\"\xfe\"}").await.as_deref(),
        Some(&b"\"\xfe\""[..])
    );

    let field = |body| body_value(body, BodyConfig::new().jq("{q: .id}").unwrap(), "q");
    assert_ne!(
        field(b"{\"id\":\"\xff\"}").await,
        field(b"{\"id\":\"\xfe\"}").await
    );
}

/// An object output gives one part per field; a nested field value is keyed as
/// compact JSON, with the bytes of its strings.
#[tokio::test]
async fn test_jq_nested_value_is_compact_json() {
    let field = |body: &'static [u8], name| {
        body_value(body, BodyConfig::new().jq(".filter").unwrap(), name)
    };
    let body = br#"{"filter": {"tags": ["a", "b\"c"], "n": 1.5, "x": null}}"#;
    assert_eq!(
        field(body, "tags").await.as_deref(),
        Some(&br#"["a","b\"c"]"#[..])
    );
    assert_eq!(field(body, "n").await.as_deref(), Some(&b"1.5"[..]));
    assert_eq!(field(body, "x").await, None);
    assert_ne!(
        field(b"{\"filter\": {\"tags\": [\"\xff\"]}}", "tags").await,
        field(b"{\"filter\": {\"tags\": [\"\xfe\"]}}", "tags").await
    );
}

/// The body regex matches bytes, so a body that is not UTF-8 keeps its bytes.
#[tokio::test]
async fn test_body_regex_capture_keeps_its_bytes() {
    let config = || BodyConfig::new().key("id").regex(r"id=((?-u:.)+)").unwrap();
    assert_eq!(
        body_value(b"id=\xff\x01", config(), "id").await.as_deref(),
        Some(&b"\xff\x01"[..])
    );
    assert_eq!(
        body_value(b"id=\xfe\x01", config(), "id").await.as_deref(),
        Some(&b"\xfe\x01"[..])
    );
}

// --- jq numbers in keys ---

/// The body key parts of `body` under the jq filter `filter`, or the message of
/// the rejection.
async fn jq_key(filter: &str, body: &str) -> Result<Vec<(String, Option<Vec<u8>>)>, String> {
    let request = Request::builder()
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            body.to_owned(),
        ))))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().body(BodyConfig::new().jq(filter).unwrap());
    match extractor.get(request).await {
        Ok(parts) => {
            let (_subject, cache_key) = parts.into_cache_key();
            Ok(cache_key
                .parts()
                .map(|part| (part.key().to_owned(), part.value().map(<[u8]>::to_vec)))
                .collect())
        }
        Err(rejected) => Err(rejected.into_parts().1.message().to_owned()),
    }
}

/// Numbers with one decimal value give one key, however the body writes them,
/// in every build of `serde_json`.
#[tokio::test]
async fn jq_numbers_with_one_value_give_one_key() {
    for group in [
        &[
            r#"{"n":1}"#,
            r#"{"n":1.0}"#,
            r#"{"n":1e0}"#,
            r#"{"n":10e-1}"#,
        ][..],
        &[r#"{"n":1.5}"#, r#"{"n":1.50}"#, r#"{"n":15e-1}"#],
        &[r#"{"n":100}"#, r#"{"n":1e2}"#],
        &[r#"{"n":[1,{"m":2.0}]}"#, r#"{"n":[1.0,{"m":2}]}"#],
    ] {
        for filter in [".n", ".n | hash"] {
            let first = jq_key(filter, group[0]).await.unwrap();
            for body in group {
                assert_eq!(
                    jq_key(filter, body).await.unwrap(),
                    first,
                    "{filter} {body}"
                );
            }
        }
    }
}

/// Numbers with different decimal values give different keys, also where
/// `serde_json` without `arbitrary_precision` would round them to one value.
#[tokio::test]
async fn jq_numbers_with_different_values_give_different_keys() {
    for (a, b) in [
        (r#"{"n":1e400}"#, r#"{"n":"null"}"#),
        (r#"{"n":1e400}"#, r#"{"n":null}"#),
        (
            r#"{"n":18446744073709551616}"#,
            r#"{"n":18446744073709551617}"#,
        ),
        (r#"{"n":1e-400}"#, r#"{"n":0}"#),
        (r#"{"n":1.00000000000000001}"#, r#"{"n":1}"#),
        (r#"{"n":[1e-400]}"#, r#"{"n":[0]}"#),
    ] {
        for filter in [".n", ".n | hash"] {
            assert_ne!(
                jq_key(filter, a).await.unwrap(),
                jq_key(filter, b).await.unwrap(),
                "{filter} {a} {b}"
            );
        }
    }
}

/// A key part holds the exact decimal value of a number, one text per value.
#[tokio::test]
async fn jq_number_key_text_is_its_exact_decimal_value() {
    for (body, text) in [
        (r#"{"n":30}"#, "30"),
        (r#"{"n":1.50}"#, "1.5"),
        (r#"{"n":1e400}"#, "1e+400"),
        (r#"{"n":18446744073709551617}"#, "18446744073709551617"),
        // An array inside the selected array is one part, as compact JSON
        (r#"{"n":[[1.0,2e0]]}"#, "[1,2]"),
    ] {
        let key = jq_key(".n", body).await.unwrap();
        assert_eq!(
            key,
            vec![("body".to_owned(), Some(text.as_bytes().to_vec()))],
            "{body}"
        );
    }
}

/// A computed number that is not finite has no decimal value, so the extractor
/// rejects the key.
#[tokio::test]
async fn jq_number_that_is_not_finite_rejects_the_key() {
    for filter in ["nan", "infinite", "-infinite", "[1, nan]", "{n: infinite}"] {
        assert_eq!(
            jq_key(filter, "{}").await,
            Err("the jq output holds a number that is not finite".to_owned()),
            "{filter}"
        );
    }
}

// --- jq values of different types ---

/// Values of different JSON types never share a key or a hash, because a value
/// is keyed as its JSON text and `hash` digests that text.
#[tokio::test]
async fn jq_values_of_different_types_give_different_keys() {
    for (a, b) in [
        ("1.0", r#""1""#),
        ("1e400", r#""1e+400""#),
        ("1", r#""1""#),
        ("true", r#""true""#),
        ("null", r#""null""#),
        ("[1]", r#""[1]""#),
        (r#"{"a":1}"#, r#""{\"a\":1}""#),
    ] {
        let a = format!(r#"{{"items":{a}}}"#);
        let b = format!(r#"{{"items":{b}}}"#);
        for filter in [".items", ".items | hash"] {
            assert_ne!(
                jq_key(filter, &a).await.unwrap(),
                jq_key(filter, &b).await.unwrap(),
                "{filter} {a} {b}"
            );
        }
    }
}

/// A string is keyed as its JSON text: quoted, with `"`, `\` and control
/// characters escaped. A part name stays plain text.
#[tokio::test]
async fn jq_string_key_text_is_quoted_json() {
    for (filter, body, name, text) in [
        (".s", r#"{"s":"US"}"#, "body", r#""US""#),
        (".s", r#"{"s":"a\"b\\c\nd"}"#, "body", r#""a\"b\\c\nd""#),
        ("{country: .s}", r#"{"s":"US"}"#, "country", r#""US""#),
    ] {
        assert_eq!(
            jq_key(filter, body).await.unwrap(),
            vec![(name.to_owned(), Some(text.as_bytes().to_vec()))],
            "{filter} {body}"
        );
    }
}

/// jaq reads any value as the key of an object. As a string with its JSON, `1` was
/// the same key as `"1"`, and a nested object doubled in size with each level. The
/// name of a part is text, so such a field rejects the key.
#[tokio::test]
async fn jq_object_key_that_is_not_a_string_keeps_its_text() {
    for value in ["{1:2}", r#"{"1":2}"#, "{{{}:1}:1}"] {
        assert_eq!(
            jq_key(".q", &format!(r#"{{"q":{{"a":{value}}}}}"#)).await,
            Ok(vec![("a".to_owned(), Some(value.as_bytes().to_vec()))])
        );
    }
    assert_eq!(
        jq_key(".q", r#"{"q":{1:2}}"#).await,
        Err("a key of the jq output is not a UTF-8 string".to_owned())
    );
}

/// A filter that fails at run time gives no key: the outputs before the failure,
/// or none at all, would give requests that differ one key.
#[tokio::test]
async fn jq_that_fails_at_run_time_rejects_the_key() {
    for (filter, body) in [
        (".items[0]", r#"{"items":"US"}"#),
        (".items[0]", r#"{"items":"DE"}"#),
        (".items[0], .items[1][0]", r#"{"items":[1,"x"]}"#),
        ("error(\"x\")", "{}"),
        ("nan | hash", "{}"),
    ] {
        assert_eq!(
            jq_key(filter, body).await,
            Err(format!("the jq expression `{filter}` failed at run time")),
            "{filter} {body}"
        );
    }
}

/// A filter that keeps failing after its first error still returns: the
/// extractor stops at the first error.
#[test]
fn jq_that_fails_repeatedly_returns() {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let runtime = Builder::new_current_thread().build().unwrap();
        let key = runtime.block_on(jq_key(".items[1] | tonumber", r#"{"items":[1,"x"]}"#));
        sender.send(key).ok();
    });
    let key = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("the extractor did not return");
    assert!(key.is_err(), "{key:?}");
}

/// No output is a valid answer, not a failure: the key has no body parts.
#[tokio::test]
async fn jq_without_output_gives_a_key_without_body_parts() {
    assert_eq!(jq_key("empty", "{}").await, Ok(Vec::new()));
}
