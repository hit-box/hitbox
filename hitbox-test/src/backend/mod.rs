use std::future::Ready;

use chrono::{DateTime, Utc};
use hitbox_backend::format::{Format, FormatExt};
use hitbox_backend::{Backend, CacheBackend, CacheKeyFormat, DeleteStatus};
use hitbox_core::tag::{CacheTag, CacheTags, TagExtractor};
use hitbox_core::{
    BoxContext, CacheContext, CacheKey, CachePolicy, CacheValue, CacheableResponse,
    EntityPolicyConfig, Predicate, ResponseCachePolicy,
};
use serde::{Deserialize, Serialize};

/// Test response type for backend testing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct TestResponse {
    pub id: u64,
    pub name: String,
    pub data: Vec<u8>,
}

impl TestResponse {
    pub fn new(id: u64, name: impl Into<String>, data: Vec<u8>) -> Self {
        Self {
            id,
            name: name.into(),
            data,
        }
    }
}

impl CacheableResponse for TestResponse {
    type Cached = Self;
    type Subject = Self;
    type IntoCachedFuture = Ready<CachePolicy<Self::Cached, Self>>;
    type FromCachedFuture = Ready<Self>;

    async fn cache_policy<P, EP, TE>(
        self,
        _predicates: P,
        _error_predicates: EP,
        _tag_extractor: Option<TE>,
        _config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        // Always cacheable for testing
        (
            ResponseCachePolicy::Cacheable(CacheValue::new(self.clone(), None, None)),
            Vec::new(),
        )
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        std::future::ready(CachePolicy::Cacheable(self))
    }

    fn from_cached(cached: Self::Cached) -> Self::FromCachedFuture {
        std::future::ready(cached)
    }
}

/// Generic backend test suite
///
/// This function runs a comprehensive test suite against any backend implementation.
/// It tests all core backend functionality including:
/// - Write and read operations
/// - Serialization with different formats
/// - TTL expiration
/// - Delete operations
/// - Missing key handling
/// - Metadata (expire/stale) preservation
pub async fn run_backend_tests<B: CacheBackend + Send + Sync>(backend: &B) {
    test_write_and_read(backend).await;
    test_write_and_read_with_metadata(backend).await;
    test_delete_existing(backend).await;
    test_delete_missing(backend).await;
    test_read_nonexistent(backend).await;
    test_overwrite(backend).await;
    test_multiple_keys(backend).await;
    test_binary_data(backend).await;
    test_expire_metadata_exact_match(backend).await;
    test_stale_metadata_exact_match(backend).await;
    test_expire_and_stale_combined(backend).await;
    test_no_metadata(backend).await;
    test_write_replaces_metadata(backend).await;
    test_tags_round_trip(backend).await;
    test_request_only_tags_round_trip(backend).await;
    test_invalidate_then_invalidated(backend).await;
    test_invalidated_unknown_tags(backend).await;
    test_invalidate_overwrites_timestamp(backend).await;
}

async fn test_write_and_read<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "write-read");
    let response = TestResponse::new(1, "test-response", vec![1, 2, 3, 4, 5]);
    let value = CacheValue::new(response.clone(), None, None);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached_value = result.unwrap();
    assert_eq!(*cached_value.data(), response, "data should match");
}

async fn test_write_and_read_with_metadata<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "with-metadata");
    let response = TestResponse::new(2, "metadata-test", vec![10, 20, 30]);

    let expire = Some(Utc::now() + chrono::Duration::hours(1));
    let stale = Some(Utc::now() + chrono::Duration::minutes(30));
    let value = CacheValue::new(response.clone(), expire, stale);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached_value = result.unwrap();
    assert_eq!(*cached_value.data(), response, "data should match");
    assert!(cached_value.expire().is_some(), "expire should be set");
    assert!(cached_value.stale().is_some(), "stale should be set");
}

async fn test_delete_existing<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "delete-existing");
    let response = TestResponse::new(3, "delete-test", vec![]);
    let value = CacheValue::new(response, None, None);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Delete
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let status = backend
        .delete(&key, &mut ctx)
        .await
        .expect("failed to delete");
    assert_eq!(status, DeleteStatus::Deleted(1), "should delete 1 key");

    // Verify deleted
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");
    assert!(result.is_none(), "value should not exist after delete");
}

async fn test_delete_missing<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "delete-missing");

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let status = backend
        .delete(&key, &mut ctx)
        .await
        .expect("failed to delete");
    assert_eq!(status, DeleteStatus::Missing, "should report missing");
}

async fn test_read_nonexistent<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "nonexistent");

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");
    assert!(result.is_none(), "nonexistent key should return None");
}

async fn test_overwrite<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "overwrite");

    // Write first value
    let response1 = TestResponse::new(4, "original", vec![1, 2, 3]);
    let value1 = CacheValue::new(response1, None, None);
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value1, &mut ctx)
        .await
        .expect("failed to write first value");

    // Overwrite with second value
    let response2 = TestResponse::new(5, "updated", vec![4, 5, 6, 7]);
    let value2 = CacheValue::new(response2.clone(), None, None);
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value2, &mut ctx)
        .await
        .expect("failed to overwrite");

    // Read and verify we get the second value
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");
    assert!(result.is_some(), "value should exist");
    assert_eq!(
        *result.unwrap().data(),
        response2,
        "should get updated value"
    );
}

async fn test_multiple_keys<B: CacheBackend>(backend: &B) {
    let keys_and_values = vec![
        (
            CacheKey::from_str("test", "multi-1"),
            TestResponse::new(10, "first", vec![1]),
        ),
        (
            CacheKey::from_str("test", "multi-2"),
            TestResponse::new(20, "second", vec![2, 2]),
        ),
        (
            CacheKey::from_str("test", "multi-3"),
            TestResponse::new(30, "third", vec![3, 3, 3]),
        ),
    ];

    // Write all
    for (key, response) in &keys_and_values {
        let value = CacheValue::new(response.clone(), None, None);
        let mut ctx: BoxContext = CacheContext::default().boxed();
        backend
            .set::<TestResponse>(key, &value, &mut ctx)
            .await
            .expect("failed to write");
    }

    // Read all and verify
    for (key, expected_response) in &keys_and_values {
        let mut ctx: BoxContext = CacheContext::default().boxed();
        let result: Option<CacheValue<TestResponse>> = backend
            .get::<TestResponse>(key, &mut ctx)
            .await
            .expect("failed to read");
        assert!(result.is_some(), "value should exist for key");
        assert_eq!(
            *result.unwrap().data(),
            *expected_response,
            "data should match for key"
        );
    }
}

async fn test_binary_data<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "binary");

    // Create response with various binary data
    let binary_data: Vec<u8> = (0..=255).collect();
    let response = TestResponse::new(99, "binary-test", binary_data.clone());
    let value = CacheValue::new(response.clone(), None, None);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write binary data");

    // Read
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "binary value should exist");
    let cached = result.unwrap();
    assert_eq!(
        cached.data().data,
        binary_data,
        "binary data should match exactly"
    );
}

// =============================================================================
// TTL/Stale Metadata Tests
// =============================================================================

/// Check if two DateTimes match at millisecond precision.
/// Some backends store timestamps at millisecond precision, losing sub-ms data.
fn times_match(actual: Option<DateTime<Utc>>, expected: Option<DateTime<Utc>>) -> bool {
    match (actual, expected) {
        (Some(a), Some(e)) => a.timestamp_millis() == e.timestamp_millis(),
        (None, None) => true,
        _ => false,
    }
}

async fn test_expire_metadata_exact_match<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "expire-exact");
    let response = TestResponse::new(200, "expire-test", vec![1, 2, 3]);

    // Use a specific expire time
    let expire_time = Utc::now() + chrono::Duration::seconds(3600);
    let value = CacheValue::new(response.clone(), Some(expire_time), None);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read and verify exact expire time
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached = result.unwrap();
    assert_eq!(*cached.data(), response, "data should match");
    assert!(
        times_match(cached.expire(), Some(expire_time)),
        "expire time should match (at ms precision): actual={:?}, expected={:?}",
        cached.expire(),
        expire_time
    );
    assert!(cached.stale().is_none(), "stale should be None");
}

async fn test_stale_metadata_exact_match<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "stale-exact");
    let response = TestResponse::new(201, "stale-test", vec![4, 5, 6]);

    // Use specific expire and stale times
    let expire_time = Utc::now() + chrono::Duration::seconds(3600);
    let stale_time = Utc::now() + chrono::Duration::seconds(1800);
    let value = CacheValue::new(response.clone(), Some(expire_time), Some(stale_time));

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read and verify exact stale time
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached = result.unwrap();
    assert_eq!(*cached.data(), response, "data should match");
    assert!(
        times_match(cached.stale(), Some(stale_time)),
        "stale time should match (at ms precision): actual={:?}, expected={:?}",
        cached.stale(),
        stale_time
    );
    assert!(
        times_match(cached.expire(), Some(expire_time)),
        "expire time should match (at ms precision): actual={:?}, expected={:?}",
        cached.expire(),
        expire_time
    );
}

async fn test_expire_and_stale_combined<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "expire-stale-combined");
    let response = TestResponse::new(202, "combined-test", vec![7, 8, 9]);

    // Set expire far in the future, stale closer
    let expire_time = Utc::now() + chrono::Duration::hours(24);
    let stale_time = Utc::now() + chrono::Duration::hours(1);
    let value = CacheValue::new(response.clone(), Some(expire_time), Some(stale_time));

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read and verify both metadata fields
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached = result.unwrap();
    assert_eq!(*cached.data(), response, "data should match");
    assert!(
        times_match(cached.expire(), Some(expire_time)),
        "expire time should match (at ms precision): actual={:?}, expected={:?}",
        cached.expire(),
        expire_time
    );
    assert!(
        times_match(cached.stale(), Some(stale_time)),
        "stale time should match (at ms precision): actual={:?}, expected={:?}",
        cached.stale(),
        stale_time
    );

    // Verify stale < expire (logical consistency)
    assert!(
        stale_time < expire_time,
        "stale time should be before expire time"
    );
}

async fn test_no_metadata<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "no-metadata");
    let response = TestResponse::new(203, "no-metadata-test", vec![10, 11, 12]);

    // No expire, no stale
    let value = CacheValue::new(response.clone(), None, None);

    // Write
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read and verify no metadata
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached = result.unwrap();
    assert_eq!(*cached.data(), response, "data should match");
    assert!(cached.expire().is_none(), "expire should be None");
    assert!(cached.stale().is_none(), "stale should be None");
}

/// A write replaces the complete entry: no time and no tag of the old one stays.
async fn test_write_replaces_metadata<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "replace-metadata");
    let now = Utc::now();
    let old = CacheValue::new(
        TestResponse::new(204, "old", vec![1]),
        Some(now + chrono::Duration::hours(2)),
        Some(now + chrono::Duration::hours(1)),
    )
    .with_tags(CacheTags::response_only(vec![CacheTag::new("etag:old")]));
    let new = CacheValue::new(TestResponse::new(205, "new", vec![2]), None, None);

    for value in [&old, &new] {
        let mut ctx: BoxContext = CacheContext::default().boxed();
        backend
            .set::<TestResponse>(&key, value, &mut ctx)
            .await
            .expect("failed to write");
    }

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let cached = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read")
        .expect("value should exist");
    assert_eq!(cached.data(), new.data(), "data should be new");
    assert_eq!(cached.expire(), None, "old expire should be gone");
    assert_eq!(cached.stale(), None, "old stale should be gone");
    assert_eq!(cached.tags(), None, "old tags should be gone");
}

// =============================================================================
// Tag Storage and Invalidation Tests
// =============================================================================

async fn test_tags_round_trip<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "tags-both-sides");
    let response = TestResponse::new(300, "tags-test", vec![1, 2, 3]);
    let tags = CacheTags::new(
        vec![CacheTag::new("user:42"), CacheTag::new("region:eu")],
        vec![CacheTag::new("etag:abc123")],
    );
    let value = CacheValue::new(response.clone(), None, None).with_tags(tags.clone());

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    assert!(result.is_some(), "value should exist");
    let cached = result.unwrap();
    assert_eq!(*cached.data(), response, "data should match");
    let read_tags = cached.tags().expect("tags should be present");
    assert_eq!(read_tags, &tags, "tags should round-trip identically");
}

async fn test_request_only_tags_round_trip<B: CacheBackend>(backend: &B) {
    let key = CacheKey::from_str("test", "tags-request-only");
    let response = TestResponse::new(301, "request-tags-test", vec![4, 5, 6]);
    let tags = CacheTags::request_only(vec![CacheTag::new("tenant:7")]);
    let value = CacheValue::new(response.clone(), None, None).with_tags(tags.clone());

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to read");

    let cached = result.expect("value should exist");
    let read_tags = cached.tags().expect("tags should be present");
    assert_eq!(
        read_tags.request,
        Some(vec![CacheTag::new("tenant:7")]),
        "request tags should round-trip"
    );
    assert_eq!(
        read_tags.response, None,
        "response side should remain None (unconfigured)"
    );
}

async fn test_invalidate_then_invalidated<B: CacheBackend>(backend: &B) {
    let tag = CacheTag::new("invalidate-test:basic");

    // Compare at ms precision — backends may truncate timestamps to milliseconds.
    let before = Utc::now().timestamp_millis();
    backend
        .invalidate(&tag)
        .await
        .expect("invalidate should succeed");
    let after = Utc::now().timestamp_millis();

    let timestamps = backend
        .invalidated(std::slice::from_ref(&tag))
        .await
        .expect("invalidated lookup should succeed");

    let ts = timestamps
        .get(&tag)
        .expect("timestamp should be present for invalidated tag")
        .timestamp_millis();
    assert!(
        ts >= before && ts <= after,
        "invalidation timestamp should fall within the call window (ms): ts={}, before={}, after={}",
        ts,
        before,
        after
    );
}

async fn test_invalidated_unknown_tags<B: CacheBackend>(backend: &B) {
    let unknown = vec![
        CacheTag::new("unknown:never-invalidated-1"),
        CacheTag::new("unknown:never-invalidated-2"),
    ];

    let timestamps = backend
        .invalidated(&unknown)
        .await
        .expect("invalidated lookup should succeed");

    assert!(
        timestamps.is_empty(),
        "unknown tags should produce an empty map: got {:?}",
        timestamps
    );
}

async fn test_invalidate_overwrites_timestamp<B: CacheBackend>(backend: &B) {
    let tag = CacheTag::new("invalidate-test:overwrite");

    backend
        .invalidate(&tag)
        .await
        .expect("first invalidate should succeed");
    let first = backend
        .invalidated(std::slice::from_ref(&tag))
        .await
        .expect("first lookup should succeed")
        .get(&tag)
        .copied()
        .expect("first timestamp should be present");

    // Sleep just enough to guarantee a strictly later timestamp regardless of
    // backend storage precision (some backends store at ms precision).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    backend
        .invalidate(&tag)
        .await
        .expect("second invalidate should succeed");
    let second = backend
        .invalidated(std::slice::from_ref(&tag))
        .await
        .expect("second lookup should succeed")
        .get(&tag)
        .copied()
        .expect("second timestamp should be present");

    assert!(
        second > first,
        "second invalidate should write a strictly later timestamp: first={:?}, second={:?}",
        first,
        second
    );
}

/// Test UrlEncoded key + JSON value format
pub async fn test_url_encoded_key_json_value<B: Backend + CacheBackend>(backend: &B) {
    // Verify backend key format configuration
    assert_eq!(
        backend.key_format(),
        &CacheKeyFormat::UrlEncoded,
        "backend should use UrlEncoded key format"
    );

    let key = CacheKey::from_str("format-test", "url-json");
    let response = TestResponse::new(100, "url-json-test", vec![1, 2, 3]);
    let value = CacheValue::new(response.clone(), None, None);

    // Write and read
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read raw to verify format
    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read raw")
        .expect("value should exist");

    // Decompress the data before validating format
    let decompressed = backend
        .compressor()
        .decompress(raw_value.data().clone())
        .expect("failed to decompress");

    // Verify it's valid JSON
    let as_string =
        String::from_utf8(decompressed.to_vec()).expect("Value should be valid UTF-8 JSON");
    assert!(
        as_string.contains("\"id\"") || as_string.contains("id"),
        "Value should contain JSON fields"
    );

    // Verify can deserialize
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize");
    assert!(result.is_some());
    assert_eq!(*result.unwrap().data(), response);
}

/// Test UrlEncoded key + Bincode value format
pub async fn test_url_encoded_key_bincode_value<B: Backend + CacheBackend>(backend: &B) {
    assert_eq!(
        backend.key_format(),
        &CacheKeyFormat::UrlEncoded,
        "backend should use UrlEncoded key format"
    );

    let key = CacheKey::from_str("format-test", "url-bincode");
    let response = TestResponse::new(101, "url-bincode-test", vec![4, 5, 6]);
    let value = CacheValue::new(response.clone(), None, None);

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read raw to verify format
    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read raw")
        .expect("value should exist");

    // Decompress the data before validating format
    let decompressed = backend
        .compressor()
        .decompress(raw_value.data().clone())
        .expect("failed to decompress");

    // Verify it's NOT readable JSON (binary format)
    let as_string = String::from_utf8(decompressed.to_vec());
    assert!(
        as_string.is_err() || !as_string.unwrap().contains("\"id\""),
        "Value should be in Bincode format (binary), not JSON"
    );

    // Verify can deserialize
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize");
    assert!(result.is_some());
    assert_eq!(*result.unwrap().data(), response);
}

/// Test Bitcode key + JSON value format
pub async fn test_bitcode_key_json_value<B: Backend + CacheBackend>(backend: &B) {
    assert_eq!(
        backend.key_format(),
        &CacheKeyFormat::Bitcode,
        "backend should use Bitcode key format"
    );

    let key = CacheKey::from_str("format-test", "bitcode-json");
    let response = TestResponse::new(102, "bitcode-json-test", vec![7, 8, 9]);
    let value = CacheValue::new(response.clone(), None, None);

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read raw to verify value format
    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read raw")
        .expect("value should exist");

    // Decompress the data before validating format
    let decompressed = backend
        .compressor()
        .decompress(raw_value.data().clone())
        .expect("failed to decompress");

    // Verify value is JSON
    let as_string =
        String::from_utf8(decompressed.to_vec()).expect("Value should be valid UTF-8 JSON");
    assert!(
        as_string.contains("\"id\"") || as_string.contains("id"),
        "Value should be in JSON format"
    );

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize");
    assert!(result.is_some());
    assert_eq!(*result.unwrap().data(), response);
}

/// Test Bitcode key + Bincode value format
pub async fn test_bitcode_key_bincode_value<B: Backend + CacheBackend>(backend: &B) {
    assert_eq!(
        backend.key_format(),
        &CacheKeyFormat::Bitcode,
        "backend should use Bitcode key format"
    );

    let key = CacheKey::from_str("format-test", "bitcode-bincode");
    let response = TestResponse::new(103, "bitcode-bincode-test", vec![10, 11, 12]);
    let value = CacheValue::new(response.clone(), None, None);

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    // Read raw to verify value format
    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read raw")
        .expect("value should exist");

    // Decompress the data before validating format
    let decompressed = backend
        .compressor()
        .decompress(raw_value.data().clone())
        .expect("failed to decompress");

    // Verify value is binary Bincode
    let as_string = String::from_utf8(decompressed.to_vec());
    assert!(
        as_string.is_err() || !as_string.unwrap().contains("\"id\""),
        "Value should be in Bincode format (binary), not JSON"
    );

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize");
    assert!(result.is_some());
    assert_eq!(*result.unwrap().data(), response);
}

/// Test a value format with any key format: the stored value is exactly what `format`
/// writes, and it reads back.
pub async fn test_value_format<B: Backend + CacheBackend>(backend: &B, format: &dyn Format) {
    let name = format!("{:?}", format.format_type_id());
    let key = CacheKey::from_str("format-test", &name);
    let response = TestResponse::new(104, name.as_str(), vec![13, 14, 15]);
    let value = CacheValue::new(response.clone(), None, None);

    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write");

    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read raw")
        .expect("value should exist");
    let decompressed = backend
        .compressor()
        .decompress(raw_value.data().clone())
        .expect("failed to decompress");
    let expected = format
        .serialize(&response, &CacheContext::default())
        .expect("failed to serialize");
    assert_eq!(decompressed, expected, "Value should be in {name} format");

    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize");
    assert!(result.is_some());
    assert_eq!(*result.unwrap().data(), response);
}

/// Test that compression is actually being used
///
/// This test verifies that compression is working by comparing the serialized data
/// with the raw stored data. If they're different, compression was applied.
///
/// # Arguments
/// * `backend` - Backend configured with a compressor
pub async fn test_compression_is_used<B>(backend: &B)
where
    B: Backend + CacheBackend,
{
    // Create a large, highly compressible test response with lots of repeated data
    let large_repeated_data = vec![42u8; 10000]; // 10KB of the same byte
    let key = CacheKey::from_str("compression-test", "verify-compression");
    let response = TestResponse::new(999, "compression-test-data", large_repeated_data);
    let value = CacheValue::new(response.clone(), None, None);

    // Serialize the value to get the raw uncompressed serialized bytes
    let ctx = CacheContext::default();
    let serialized = backend
        .value_format()
        .serialize(&response, &ctx)
        .expect("failed to serialize");

    // Write to backend (should apply compression via compressor)
    let mut ctx: BoxContext = CacheContext::default().boxed();
    backend
        .set::<TestResponse>(&key, &value, &mut ctx)
        .await
        .expect("failed to write to backend");

    // Read raw stored bytes
    let raw_value = backend
        .read(&key)
        .await
        .expect("failed to read from backend")
        .expect("value should exist in backend");

    // Verify compression was applied: raw stored bytes should differ from serialized bytes
    assert_ne!(
        *raw_value.data(),
        serialized,
        "Stored data should be different from serialized data if compression is applied"
    );

    // Verify backend can correctly deserialize the data
    let mut ctx: BoxContext = CacheContext::default().boxed();
    let result: Option<CacheValue<TestResponse>> = backend
        .get::<TestResponse>(&key, &mut ctx)
        .await
        .expect("failed to deserialize from backend");
    assert!(result.is_some(), "value should exist after compression");
    assert_eq!(
        *result.unwrap().data(),
        response,
        "data should be identical after compression roundtrip"
    );
}
