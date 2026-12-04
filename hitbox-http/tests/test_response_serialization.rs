// Bincode is deprecated but still supported in 0.3, so its round trips stay covered.
#![allow(deprecated)]

use std::path::Path;
use std::{env, fs};

use bytes::Bytes;
use hitbox::CacheableResponse;
use hitbox_backend::WIRE_VERSION;
#[cfg(feature = "rkyv_format")]
use hitbox_backend::format::RkyvFormat;
use hitbox_backend::format::{
    BincodeFormat, Format, FormatExt, JsonFormat, MessagePackFormat, PostcardFormat, RonFormat,
};
use hitbox_core::{BoxContext, CacheContext};
use hitbox_http::{BufferedBody, CacheableHttpResponse, SerializableHttpResponse};
use http::{HeaderMap, HeaderValue, Response, StatusCode, Version};
use http_body_util::Full;

type TestBody = BufferedBody<Full<Bytes>>;

/// Every built-in format, so each roundtrip below runs through all of them.
fn formats() -> Vec<(&'static str, Box<dyn Format>)> {
    #[allow(unused_mut)]
    let mut formats: Vec<(&'static str, Box<dyn Format>)> = vec![
        ("bincode", Box::new(BincodeFormat)),
        ("json", Box::new(JsonFormat)),
        ("message_pack", Box::new(MessagePackFormat)),
        ("postcard", Box::new(PostcardFormat)),
        ("ron", Box::new(RonFormat)),
    ];
    #[cfg(feature = "rkyv_format")]
    formats.push(("rkyv", Box::new(RkyvFormat::new())));
    formats
}

async fn body_to_string(body: TestBody) -> String {
    let collected = body.collect().await.unwrap();
    String::from_utf8_lossy(&collected.data).to_string()
}

fn compare_responses(original: &Response<TestBody>, restored: &Response<TestBody>) -> Vec<String> {
    let mut differences = Vec::new();

    if original.status() != restored.status() {
        differences.push(format!(
            "Status code mismatch: expected {}, got {}",
            original.status(),
            restored.status()
        ));
    }

    for (name, value) in original.headers() {
        let restored_values: Vec<_> = restored.headers().get_all(name).iter().collect();
        if !restored_values.contains(&value) {
            differences.push(format!(
                "Header '{}' value mismatch: original has '{}', but not found in restored response",
                name,
                value.to_str().unwrap_or("<binary>")
            ));
        }
    }

    for (name, value) in restored.headers() {
        let original_values: Vec<_> = original.headers().get_all(name).iter().collect();
        if !original_values.contains(&value) {
            differences.push(format!(
                "Extra header in restored response: '{}' = '{}'",
                name,
                value.to_str().unwrap_or("<binary>")
            ));
        }
    }

    for name in original.headers().keys() {
        let original_count = original.headers().get_all(name).iter().count();
        let restored_count = restored.headers().get_all(name).iter().count();
        if original_count != restored_count {
            differences.push(format!(
                "Header '{}' count mismatch: original has {} values, restored has {} values",
                name, original_count, restored_count
            ));
        }
    }

    differences
}

async fn assert_responses_equal(original: Response<TestBody>, restored: Response<TestBody>) {
    let (original_parts, original_body) = original.into_parts();
    let (restored_parts, restored_body) = restored.into_parts();

    let original_collected = original_body.collect().await.unwrap();
    let restored_collected = restored_body.collect().await.unwrap();

    if original_collected.data != restored_collected.data {
        panic!(
            "Response body mismatch:\nExpected: {:?}\nGot: {:?}",
            String::from_utf8_lossy(&original_collected.data),
            String::from_utf8_lossy(&restored_collected.data)
        );
    }

    let original = Response::from_parts(
        original_parts,
        BufferedBody::Complete {
            data: Some(original_collected.data),
            trailers: original_collected.trailers,
        },
    );
    let restored = Response::from_parts(
        restored_parts,
        BufferedBody::Complete {
            data: Some(restored_collected.data),
            trailers: restored_collected.trailers,
        },
    );

    let differences = compare_responses(&original, &restored);

    if !differences.is_empty() {
        panic!(
            "Response comparison failed with {} differences:\n{}",
            differences.len(),
            differences.join("\n")
        );
    }
}

/// Full serialization roundtrip: Response -> Cacheable -> Serializable -> bytes -> Serializable -> Cacheable -> Response
///
/// Runs through every built-in format, and each must restore the same `SerializableHttpResponse`.
/// Returns the response restored by the first format.
async fn roundtrip_test(response: Response<TestBody>) -> Response<TestBody> {
    let cacheable = CacheableHttpResponse::from_response(response);

    let cache_policy = cacheable.into_cached().await;
    let serializable = match cache_policy {
        hitbox::CachePolicy::Cacheable(s) => s,
        hitbox::CachePolicy::NonCacheable(_) => panic!("Expected cacheable"),
    };

    let expected = format!("{serializable:?}");
    let mut restored = None;
    for (name, format) in formats() {
        let serialized = format
            .serialize(&serializable, &CacheContext::default())
            .unwrap_or_else(|err| panic!("{name}: failed to serialize: {err}"));
        let mut ctx: BoxContext = CacheContext::default().boxed();
        let deserialized: SerializableHttpResponse = format
            .deserialize(&serialized, &mut ctx)
            .unwrap_or_else(|err| panic!("{name}: failed to deserialize: {err}"));
        assert_eq!(
            format!("{deserialized:?}"),
            expected,
            "{name}: the roundtrip changed the response"
        );
        restored.get_or_insert(deserialized);
    }

    let restored = restored.expect("at least one format");
    let cacheable_restored = CacheableHttpResponse::<Full<Bytes>>::from_cached(restored).await;

    cacheable_restored.into_response()
}

#[tokio::test]
async fn test_basic_response() {
    let original = Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("{}"))))
        .unwrap();

    let original_clone = Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("{}"))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_responses_equal(original_clone, restored).await;
}

#[tokio::test]
async fn test_multiple_header_values() {
    let mut original = Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            r#"{"status":"ok"}"#,
        ))))
        .unwrap();

    let headers = original.headers_mut();
    headers.append(
        "set-cookie",
        HeaderValue::from_static("session=abc123; Path=/"),
    );
    headers.append(
        "set-cookie",
        HeaderValue::from_static("token=xyz789; Secure"),
    );
    headers.append("set-cookie", HeaderValue::from_static("user_id=42"));

    let mut original_clone = Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            r#"{"status":"ok"}"#,
        ))))
        .unwrap();
    let headers_clone = original_clone.headers_mut();
    headers_clone.append(
        "set-cookie",
        HeaderValue::from_static("session=abc123; Path=/"),
    );
    headers_clone.append(
        "set-cookie",
        HeaderValue::from_static("token=xyz789; Secure"),
    );
    headers_clone.append("set-cookie", HeaderValue::from_static("user_id=42"));

    let restored = roundtrip_test(original).await;

    assert_responses_equal(original_clone, restored).await;
}

#[tokio::test]
async fn test_special_header_values() {
    let original = Response::builder()
        .status(200)
        .header("x-empty", "")
        .header("x-whitespace", "  value  ")
        .header("x-special", "value-with-dash_and_underscore")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.headers().get("x-empty").unwrap(), "");
    assert_eq!(restored.headers().get("x-whitespace").unwrap(), "  value  ");
    assert_eq!(
        restored.headers().get("x-special").unwrap(),
        "value-with-dash_and_underscore"
    );
}

#[tokio::test]
async fn test_different_status_codes() {
    let test_cases = vec![
        (200, "OK"),
        (201, "Created"),
        (204, "No Content"),
        (301, "Moved Permanently"),
        (302, "Found"),
        (304, "Not Modified"),
        (400, "Bad Request"),
        (404, "Not Found"),
        (500, "Internal Server Error"),
        (503, "Service Unavailable"),
    ];

    for (code, body) in test_cases {
        let original = Response::builder()
            .status(code)
            .header("content-type", "text/plain")
            .body(BufferedBody::Passthrough(Full::new(Bytes::from(body))))
            .unwrap();

        let restored = roundtrip_test(original).await;

        assert_eq!(
            restored.status().as_u16(),
            code,
            "Status code mismatch for {}",
            code
        );
        let restored_body = body_to_string(restored.into_body()).await;
        assert_eq!(restored_body, body, "Body mismatch for status {}", code);
    }
}

#[tokio::test]
async fn test_different_body_types() {
    let original = Response::builder()
        .status(204)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(""))))
        .unwrap();
    let restored = roundtrip_test(original).await;
    assert_eq!(body_to_string(restored.into_body()).await, "");

    let original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("small"))))
        .unwrap();
    let restored = roundtrip_test(original).await;
    assert_eq!(body_to_string(restored.into_body()).await, "small");

    let large_body = "x".repeat(10000);
    let large_body_bytes = Bytes::from(large_body.clone());
    let original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(large_body_bytes)))
        .unwrap();
    let restored = roundtrip_test(original).await;
    assert_eq!(body_to_string(restored.into_body()).await, large_body);
}

#[tokio::test]
async fn test_binary_data() {
    let binary_data = vec![0u8, 1, 2, 255, 254, 128, 127];
    let original = Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            binary_data,
        ))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.status(), StatusCode::OK);
    assert_eq!(
        restored.headers().get("content-type").unwrap(),
        "application/octet-stream"
    );
}

#[tokio::test]
async fn test_no_extra_headers() {
    let original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("minimal"))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.status(), StatusCode::OK);
    let body = body_to_string(restored.into_body()).await;
    assert_eq!(body, "minimal");
}

#[tokio::test]
async fn test_many_headers() {
    let mut builder = Response::builder().status(200);

    for i in 0..50 {
        builder = builder.header(format!("x-custom-{}", i), format!("value-{}", i));
    }

    let original = builder
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            "many headers",
        ))))
        .unwrap();
    let original_header_count = original.headers().len();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.headers().len(), original_header_count);
    assert_eq!(restored.headers().get("x-custom-0").unwrap(), "value-0");
    assert_eq!(restored.headers().get("x-custom-25").unwrap(), "value-25");
    assert_eq!(restored.headers().get("x-custom-49").unwrap(), "value-49");

    let body = body_to_string(restored.into_body()).await;
    assert_eq!(body, "many headers");
}

#[tokio::test]
async fn test_long_header_values() {
    let long_value = "x".repeat(1000);

    let original = Response::builder()
        .status(200)
        .header("x-long-header", long_value.as_str())
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(
        restored.headers().get("x-long-header").unwrap(),
        long_value.as_str()
    );
}

#[tokio::test]
async fn test_common_headers() {
    let original = Response::builder()
        .status(200)
        .header("content-type", "application/json; charset=utf-8")
        .header("cache-control", "max-age=3600, public")
        .header("etag", "\"686897696a7c876b7e\"")
        .header("last-modified", "Wed, 21 Oct 2015 07:28:00 GMT")
        .header("vary", "Accept-Encoding")
        .header("server", "hitbox/1.0")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            r#"{"data":"test"}"#,
        ))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(
        restored.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(
        restored.headers().get("cache-control").unwrap(),
        "max-age=3600, public"
    );
    assert_eq!(
        restored.headers().get("etag").unwrap(),
        "\"686897696a7c876b7e\""
    );
    assert_eq!(
        restored.headers().get("last-modified").unwrap(),
        "Wed, 21 Oct 2015 07:28:00 GMT"
    );
    assert_eq!(restored.headers().get("vary").unwrap(), "Accept-Encoding");
    assert_eq!(restored.headers().get("server").unwrap(), "hitbox/1.0");

    let body = body_to_string(restored.into_body()).await;
    assert_eq!(body, r#"{"data":"test"}"#);
}

#[tokio::test]
async fn test_redirect_response() {
    let original = Response::builder()
        .status(302)
        .header("location", "https://example.com/new-location")
        .header("cache-control", "no-cache")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(""))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.status(), StatusCode::FOUND);
    assert_eq!(
        restored.headers().get("location").unwrap(),
        "https://example.com/new-location"
    );
    assert_eq!(restored.headers().get("cache-control").unwrap(), "no-cache");
}

#[tokio::test]
async fn test_json_response_with_unicode() {
    let json_body = r#"{"message":"Hello 世界 🌍","emoji":"🚀"}"#;

    let original = Response::builder()
        .status(200)
        .header("content-type", "application/json; charset=utf-8")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(json_body))))
        .unwrap();

    let restored = roundtrip_test(original).await;

    assert_eq!(restored.status(), StatusCode::OK);
    let body = body_to_string(restored.into_body()).await;
    assert_eq!(body, json_body);
}

#[tokio::test]
#[should_panic(expected = "Response comparison failed with")]
async fn test_comparison_detects_status_mismatch() {
    let original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    let different = Response::builder()
        .status(404)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    assert_responses_equal(original, different).await;
}

#[tokio::test]
#[should_panic(expected = "Response body mismatch")]
async fn test_comparison_detects_body_mismatch() {
    let original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            "original body",
        ))))
        .unwrap();

    let different = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            "different body",
        ))))
        .unwrap();

    assert_responses_equal(original, different).await;
}

#[tokio::test]
#[should_panic(expected = "Response comparison failed with")]
async fn test_comparison_detects_header_mismatch() {
    let original = Response::builder()
        .status(200)
        .header("x-custom", "value1")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    let different = Response::builder()
        .status(200)
        .header("x-custom", "value2")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();

    assert_responses_equal(original, different).await;
}

#[tokio::test]
#[should_panic(expected = "count mismatch")]
async fn test_comparison_detects_multivalue_count_mismatch() {
    let mut original = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();
    original
        .headers_mut()
        .append("set-cookie", HeaderValue::from_static("a=1"));
    original
        .headers_mut()
        .append("set-cookie", HeaderValue::from_static("b=2"));

    let mut different = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("test"))))
        .unwrap();
    different
        .headers_mut()
        .append("set-cookie", HeaderValue::from_static("a=1"));

    assert_responses_equal(original, different).await;
}

#[tokio::test]
async fn test_every_byte_a_header_value_may_hold() {
    // RFC 9110 section 5.5: HTAB, SP, VCHAR (0x21-0x7E) and obs-text (0x80-0xFF).
    let mut builder = Response::builder();
    let mut expected = Vec::new();
    for byte in (0x09..=0x09u8).chain(0x20..=0x7e).chain(0x80..=0xff) {
        // One value per byte, alone and inside text, under a single repeated name.
        for bytes in [vec![byte], vec![b'a', byte, b'b']] {
            let value = HeaderValue::from_bytes(&bytes).unwrap();
            builder = builder.header("x-byte", value.clone());
            expected.push(value);
        }
    }
    let response = builder
        .body(BufferedBody::Passthrough(Full::new(Bytes::from("body"))))
        .unwrap();

    let restored = roundtrip_test(response).await;

    let values: Vec<_> = restored
        .headers()
        .get_all("x-byte")
        .iter()
        .cloned()
        .collect();
    assert_eq!(values, expected);
}

#[tokio::test]
async fn test_non_ascii_header_values() {
    // Raw UTF-8, as some servers send in `content-disposition`, and an obs-text byte (Latin-1 `é`).
    let utf8 = HeaderValue::from_bytes("attachment; filename=\"résumé.pdf\"".as_bytes()).unwrap();
    let latin1 = HeaderValue::from_bytes(b"caf\xe9").unwrap();
    let detail = HeaderValue::from_bytes("ошибка".as_bytes()).unwrap();

    let mut trailers = HeaderMap::new();
    trailers.insert("x-detail", detail.clone());
    let response = Response::builder()
        .header("content-disposition", utf8.clone())
        .header("x-latin1", latin1.clone())
        .header("x-mixed", "plain")
        .header("x-mixed", latin1.clone())
        .body(BufferedBody::Complete {
            data: Some(Bytes::from("body")),
            trailers: Some(trailers),
        })
        .unwrap();

    let restored = roundtrip_test(response).await;

    let headers = restored.headers();
    assert_eq!(headers.get("content-disposition"), Some(&utf8));
    assert_eq!(headers.get("x-latin1"), Some(&latin1));
    let mixed: Vec<_> = headers.get_all("x-mixed").iter().collect();
    assert_eq!(mixed, [&HeaderValue::from_static("plain"), &latin1]);
    let trailers = restored
        .into_body()
        .collect()
        .await
        .unwrap()
        .trailers
        .expect("trailers should survive the roundtrip");
    assert_eq!(trailers.get("x-detail"), Some(&detail));
}

#[tokio::test]
async fn test_roundtrip_preserves_trailers() {
    // Build a response with trailers (simulating a gRPC response)
    let mut trailer_map = HeaderMap::new();
    trailer_map.insert("grpc-status", HeaderValue::from_static("0"));
    trailer_map.insert("grpc-message", HeaderValue::from_static("OK"));

    let response = Response::builder()
        .status(200)
        .header("content-type", "application/grpc")
        .body(BufferedBody::Complete {
            data: Some(Bytes::from("\x00\x00\x00\x00\x05hello")),
            trailers: Some(trailer_map),
        })
        .unwrap();

    let restored = roundtrip_test(response).await;

    assert_eq!(restored.status(), StatusCode::OK);
    assert_eq!(
        restored.headers().get("content-type").unwrap(),
        "application/grpc"
    );

    // Collect the restored body and verify trailers survived the roundtrip
    let collected = restored.into_body().collect().await.unwrap();
    assert_eq!(collected.data, Bytes::from("\x00\x00\x00\x00\x05hello"));
    let trailers = collected
        .trailers
        .expect("Trailers should survive cache roundtrip");
    assert_eq!(trailers.get("grpc-status").unwrap(), "0");
    assert_eq!(trailers.get("grpc-message").unwrap(), "OK");
}

#[tokio::test]
async fn test_roundtrip_without_trailers_still_works() {
    // Ensure existing non-trailer responses still work (backwards compat)
    let response = Response::builder()
        .status(200)
        .header("content-type", "text/plain")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from(
            "no trailers here",
        ))))
        .unwrap();

    let restored = roundtrip_test(response).await;

    assert_eq!(restored.status(), StatusCode::OK);
    let collected = restored.into_body().collect().await.unwrap();
    assert_eq!(collected.data, Bytes::from("no trailers here"));
    // No trailers expected
    assert!(collected.trailers.is_none());
}

/// Builds the cached form of a response, as `CacheableHttpResponse::into_cached` stores it.
async fn into_serializable(response: Response<TestBody>) -> SerializableHttpResponse {
    match CacheableHttpResponse::from_response(response)
        .into_cached()
        .await
    {
        hitbox::CachePolicy::Cacheable(serializable) => serializable,
        hitbox::CachePolicy::NonCacheable(_) => panic!("Expected cacheable"),
    }
}

#[tokio::test]
async fn test_text_formats_keep_the_field_shape() {
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from_static("0"));
    let response = Response::builder()
        .status(201)
        .header("content-type", "text/plain")
        .header("set-cookie", "a=1")
        .header("set-cookie", "b=2")
        .body(BufferedBody::Complete {
            data: Some(Bytes::from("hi")),
            trailers: Some(trailers),
        })
        .unwrap();
    let serializable = into_serializable(response).await;

    assert_eq!(
        serde_json::to_value(&serializable).unwrap(),
        serde_json::json!({
            "status": 201,
            "version": "HTTP/1.1",
            "body": [104, 105],
            "headers": {"content-type": "text/plain", "set-cookie": ["a=1", "b=2"]},
            "trailers": {"grpc-status": "0"},
        })
    );
    assert_eq!(
        ron::to_string(&serializable).unwrap(),
        r#"(status:201,version:"HTTP/1.1",body:b"hi",headers:{"content-type":"text/plain","set-cookie":["a=1","b=2"]},trailers:{"grpc-status":"0"})"#
    );
}

/// Asserts that `bytes` equal `tests/golden/v{WIRE_VERSION}/<name>`, or writes the file when
/// `HITBOX_BLESS_GOLDEN` is set. Files in `v1/` may change until 0.3.0 ships; after that a changed
/// layout needs a new `WIRE_VERSION`.
fn assert_golden(name: &str, bytes: &[u8]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/v{WIRE_VERSION}"))
        .join(name);
    if env::var_os("HITBOX_BLESS_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        return;
    }
    let expected = fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "{}: {err}; run with HITBOX_BLESS_GOLDEN=1 to create it",
            path.display()
        )
    });
    assert!(
        expected == bytes,
        "the stored layout `{name}` changed: {} bytes now, {} in {}",
        bytes.len(),
        expected.len(),
        path.display()
    );
}

#[tokio::test]
async fn test_stored_layout_is_stable() {
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from_static("0"));
    let response = Response::builder()
        .status(201)
        .version(Version::HTTP_2)
        .header("content-type", "application/json")
        .header("set-cookie", "a=1")
        .header("set-cookie", "b=2")
        .header("x-latin1", HeaderValue::from_bytes(b"caf\xe9").unwrap())
        .body(BufferedBody::Complete {
            data: Some(Bytes::from(r#"{"id":42}"#)),
            trailers: Some(trailers),
        })
        .unwrap();
    let serializable = into_serializable(response).await;

    let bytes = PostcardFormat
        .serialize(&serializable, &CacheContext::default())
        .unwrap();
    assert_golden("response_postcard.bin", &bytes);
}
