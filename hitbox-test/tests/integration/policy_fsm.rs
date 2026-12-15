//! The plain cache future with HTTP requests and responses: a request that the
//! predicates turn away or cannot evaluate, a rejected key and rejected request
//! tags bypass the cache with no read and no write; an upstream error is served
//! and not written, on a miss and in a background refresh; and a background
//! refresh writes in the key scope of its future.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{TimeDelta, Utc};
use futures::future::BoxFuture;
use hitbox::backend::CacheBackend;
use hitbox::concurrency::NoopConcurrencyManager;
use hitbox::fsm::CacheFuture;
use hitbox::offload::OffloadManager;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::tag::{ExtractorExt, NeutralTagExtractor, TagExtractor};
use hitbox::{
    CacheContext, CacheKey, CachePolicy, CacheStatus, CacheValue, CacheableResponse,
    DisabledOffload, Extractor, ExtractorRejected, KeyParts, KeyScope, Neutral, Never, Predicate,
    Raw, Upstream,
};
use hitbox_http::extractors::{NeutralExtractor, PathExtractor};
use hitbox_http::predicates::body::{JqExpression, JqOperation, Operation};
use hitbox_http::predicates::request::method::Operation as MethodOp;
use hitbox_http::predicates::request::{BodyPredicate, MethodPredicate};
use hitbox_http::predicates::{NeutralRequestPredicate, NeutralResponsePredicate};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use hitbox_test::mock_backend::MockBackend;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;

type Body = Full<Bytes>;
type HttpRequest = CacheableHttpRequest<Body>;
type HttpResponse = CacheableHttpResponse<Body>;

/// A request with `method`, `path` and `body`.
fn request(method: Method, path: &str, body: &'static str) -> HttpRequest {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body.as_bytes(),
        ))))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

/// A GET request for `path`, without a body.
fn get(path: &str) -> HttpRequest {
    request(Method::GET, path, "")
}

/// A response with `status` and `body`.
fn response(status: StatusCode, body: &'static str) -> HttpResponse {
    let response = Response::builder()
        .status(status)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body.as_bytes(),
        ))))
        .unwrap();
    CacheableHttpResponse::from_response(response)
}

/// The status and the body of `response`.
async fn status_and_body(response: HttpResponse) -> (StatusCode, Bytes) {
    let response = response.into_response();
    let status = response.status();
    let Ok(collected) = response.into_body().collect().await else {
        panic!("the body must read");
    };
    (status, collected.data)
}

/// A body operation that runs the jq `expression`.
fn jq(expression: &str, operation: JqOperation) -> Operation {
    Operation::Jq {
        filter: JqExpression::compile(expression).unwrap(),
        operation,
    }
}

/// Answers each request with `status` and `body`, and counts its calls.
#[derive(Clone)]
struct HttpUpstream {
    status: StatusCode,
    body: &'static str,
    calls: Arc<AtomicUsize>,
}

impl HttpUpstream {
    fn new(status: StatusCode, body: &'static str) -> Self {
        Self {
            status,
            body,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// How often the upstream ran.
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Upstream<HttpRequest> for HttpUpstream {
    type Response = HttpResponse;
    type Future = BoxFuture<'static, HttpResponse>;

    fn call(self, _request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            response(self.status, self.body)
        })
    }
}

/// Counts the calls of the extractor that it wraps.
struct Counting<E> {
    inner: E,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl<E> Extractor for Counting<E>
where
    E: Extractor + Send + Sync,
    E::Subject: Send + 'static,
{
    type Subject = E::Subject;

    async fn get(
        &self,
        subject: E::Subject,
    ) -> Result<KeyParts<E::Subject>, ExtractorRejected<E::Subject>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get(subject).await
    }
}

/// Caches for a minute.
fn policy() -> PolicyConfig {
    PolicyConfig::builder().ttl(Duration::from_secs(60)).build()
}

/// Caches for a minute, serves an entry that is stale and refreshes it in the
/// background.
fn stale_policy() -> PolicyConfig {
    PolicyConfig::builder()
        .ttl(Duration::from_secs(60))
        .stale(Duration::from_secs(30))
        .stale_policy(StalePolicy::OffloadRevalidate)
        .build()
}

/// The key that a request gets from an extractor without parts.
async fn neutral_key(request: HttpRequest) -> CacheKey {
    let Ok(parts) = NeutralExtractor::new().get(request).await else {
        panic!("the neutral extractor keys each request");
    };
    parts.into_cache_key().1
}

/// Whether a stored entry is to be served as it is, or refreshed.
enum Freshness {
    Fresh,
    Stale,
}

/// Stores a 200 response with `body` under `key`, which expires in an hour.
async fn store(backend: &MockBackend, key: &CacheKey, body: &'static str, freshness: Freshness) {
    let CachePolicy::Cacheable(cached) = response(StatusCode::OK, body).into_cached().await else {
        panic!("a 200 response must be cacheable");
    };
    let now = Utc::now();
    let stale = match freshness {
        Freshness::Fresh => now + TimeDelta::hours(1),
        Freshness::Stale => now - TimeDelta::seconds(1),
    };
    let value = CacheValue::new(cached, Some(now + TimeDelta::hours(1)), Some(stale));
    let mut ctx = CacheContext::default().boxed();
    backend
        .set::<HttpResponse>(key, &value, &mut ctx)
        .await
        .unwrap();
}

/// The entry under `key`, as the backend holds it.
fn entry(backend: &MockBackend, key: &CacheKey) -> Option<CacheValue<Raw>> {
    backend.cache.get(key).map(|entry| entry.value().clone())
}

/// The body of the response stored under `key`.
async fn stored_body(backend: &MockBackend, key: &CacheKey) -> Option<Bytes> {
    let mut ctx = CacheContext::default().boxed();
    let value = backend.get::<HttpResponse>(key, &mut ctx).await.unwrap()?;
    let (_, body) = status_and_body(HttpResponse::from_cached(value.into_inner()).await).await;
    Some(body)
}

/// Runs `request` through a plain cache future on `backend` and returns the
/// status and the body that the client gets.
async fn run<P, E, T>(
    backend: &Arc<MockBackend>,
    request: HttpRequest,
    upstream: &HttpUpstream,
    predicates: P,
    extractor: E,
    request_tags: T,
) -> (StatusCode, Bytes)
where
    P: Predicate<Subject = HttpRequest> + Send + Sync + 'static,
    E: Extractor<Subject = HttpRequest> + Send + Sync + 'static,
    T: TagExtractor<Subject = HttpRequest> + Send + Sync + 'static,
{
    let (response, _) = CacheFuture::new_with_tags(
        backend.clone(),
        request,
        upstream.clone(),
        predicates,
        Neutral::new(),
        extractor,
        request_tags,
        NeutralTagExtractor::default(),
        Arc::new(policy()),
        DisabledOffload,
        NoopConcurrencyManager,
    )
    .await;
    status_and_body(response).await
}

/// Runs a GET of `/users/1` through a plain cache future that serves stale
/// entries and refreshes them in the background with `upstream`, in `scope` when
/// given. Returns the cache status and the body that the client gets, once the
/// refresh is done.
async fn serve_stale<ErrP>(
    backend: &Arc<MockBackend>,
    upstream: &HttpUpstream,
    error_predicates: ErrP,
    scope: Option<(KeyScope, u32)>,
) -> (CacheStatus, Bytes)
where
    ErrP: Predicate<Subject = HttpResponse> + Send + Sync + 'static,
{
    let offload = OffloadManager::with_defaults();
    let future = CacheFuture::new(
        backend.clone(),
        get("/users/1"),
        upstream.clone(),
        Neutral::new(),
        Neutral::new(),
        NeutralExtractor::new(),
        Arc::new(stale_policy()),
        offload.clone(),
        NoopConcurrencyManager,
    );
    let future = match scope {
        Some((scope, version)) => future.with_key_scope(scope, version),
        None => future,
    };
    let (response, context) = future.with_error_predicates(error_predicates).await;
    // The refresh runs on a task of its own
    offload.wait_all().await;
    let (_, body) = status_and_body(response).await;
    (context.status, body)
}

/// A request that the request predicate does not match goes to the upstream
/// without a key: the extractor does not run, and the cache is not read or
/// written.
#[tokio::test]
async fn a_request_the_predicate_does_not_match_skips_key_extraction() {
    let backend = Arc::new(MockBackend::new());
    let upstream = HttpUpstream::new(StatusCode::OK, "from upstream");
    let extractions = Arc::new(AtomicUsize::new(0));
    let extractor = Counting {
        inner: NeutralExtractor::new(),
        calls: extractions.clone(),
    };
    // Only GET requests are cached
    let predicate = NeutralRequestPredicate::new().method(MethodOp::eq(Method::GET));

    let (status, body) = run(
        &backend,
        request(Method::POST, "/users/1", ""),
        &upstream,
        predicate,
        extractor,
        NeutralTagExtractor::default(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "from upstream");
    assert_eq!(extractions.load(Ordering::SeqCst), 0);
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
}

/// A request that the request predicate cannot evaluate, such as a body that is
/// not JSON under a jq predicate, bypasses the cache: no key, no read, no write.
#[tokio::test]
async fn a_request_predicate_that_fails_bypasses_the_cache() {
    let backend = Arc::new(MockBackend::new());
    let upstream = HttpUpstream::new(StatusCode::OK, "from upstream");
    let extractions = Arc::new(AtomicUsize::new(0));
    let extractor = Counting {
        inner: NeutralExtractor::new(),
        calls: extractions.clone(),
    };
    let predicate = NeutralRequestPredicate::new().body(jq(".scope", JqOperation::Exist));

    let (status, body) = run(
        &backend,
        request(Method::POST, "/search", "not json"),
        &upstream,
        predicate,
        extractor,
        NeutralTagExtractor::default(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "from upstream");
    assert_eq!(extractions.load(Ordering::SeqCst), 0);
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
}

/// A key that the extractor rejects means no read and no write: the request goes
/// to the upstream, and an entry under the key without the rejected parts is
/// not served.
#[tokio::test]
async fn a_rejected_key_means_no_read_and_no_write() {
    let backend = Arc::new(MockBackend::new());
    // The key that the request would get without its path parts
    let unparted = neutral_key(get("/orders/5")).await;
    store(&backend, &unparted, "cached", Freshness::Fresh).await;
    let stored = entry(&backend, &unparted);
    backend.reset_counters();
    let upstream = HttpUpstream::new(StatusCode::OK, "from upstream");
    // The path does not match the pattern, so the extractor rejects the key
    let extractor = NeutralExtractor::<Body>::new().path("/users/{id}");

    let (_, body) = run(
        &backend,
        get("/orders/5"),
        &upstream,
        Neutral::new(),
        extractor,
        NeutralTagExtractor::default(),
    )
    .await;

    assert_eq!(body, "from upstream");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(entry(&backend, &unparted), stored);
}

/// Request tags that the tag extractor rejects mean no read and no write: an
/// entry that those tags could have invalidated is not served.
#[tokio::test]
async fn rejected_request_tags_mean_no_read_and_no_write() {
    let backend = Arc::new(MockBackend::new());
    let key = neutral_key(get("/orders/5")).await;
    store(&backend, &key, "cached", Freshness::Fresh).await;
    let stored = entry(&backend, &key);
    backend.reset_counters();
    let upstream = HttpUpstream::new(StatusCode::OK, "from upstream");
    // The tags come from the path, which does not match the pattern
    let tags = NeutralExtractor::<Body>::new()
        .path("/users/{id}")
        .into_tag_extractor();

    let (_, body) = run(
        &backend,
        get("/orders/5"),
        &upstream,
        Neutral::new(),
        NeutralExtractor::new(),
        tags,
    )
    .await;

    assert_eq!(body, "from upstream");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(entry(&backend, &key), stored);
}

/// An upstream error on a miss is served and not written: the client gets the
/// 5xx, and the backend stays empty.
#[tokio::test]
async fn an_upstream_error_on_a_miss_is_served_and_not_written() {
    let backend = Arc::new(MockBackend::new());
    let upstream = HttpUpstream::new(StatusCode::SERVICE_UNAVAILABLE, "upstream down");

    let (status, body) = run(
        &backend,
        get("/users/1"),
        &upstream,
        Neutral::new(),
        NeutralExtractor::new(),
        NeutralTagExtractor::default(),
    )
    .await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, "upstream down");
    assert_eq!(upstream.calls(), 1);
    // The miss
    assert_eq!(backend.read_count(), 1);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(backend.cache_entry_count(), 0);
}

/// A 5xx in a background refresh is not written: the stale entry stays as it
/// was.
#[tokio::test]
async fn a_server_error_in_a_background_refresh_keeps_the_stale_entry() {
    let backend = Arc::new(MockBackend::new());
    let key = neutral_key(get("/users/1")).await;
    store(&backend, &key, "stale", Freshness::Stale).await;
    let stored = entry(&backend, &key);
    backend.reset_counters();
    let upstream = HttpUpstream::new(StatusCode::SERVICE_UNAVAILABLE, "upstream down");

    let (status, body) = serve_stale(&backend, &upstream, Never::new(), None).await;

    assert_eq!(status, CacheStatus::Stale);
    assert_eq!(body, "stale");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(entry(&backend, &key), stored);
}

/// A response that the error predicates of the future match is an error in a
/// background refresh too: it is not written, and the stale entry stays as it
/// was.
#[tokio::test]
async fn a_background_refresh_that_the_error_predicates_match_keeps_the_stale_entry() {
    let backend = Arc::new(MockBackend::new());
    let key = neutral_key(get("/users/1")).await;
    store(&backend, &key, "stale", Freshness::Stale).await;
    let stored = entry(&backend, &key);
    backend.reset_counters();
    // A 200 that reports an error in its body
    let upstream = HttpUpstream::new(StatusCode::OK, r#"{"errors": ["timeout"]}"#);
    let error_predicates =
        NeutralResponsePredicate::<Body>::new().body(jq(".errors", JqOperation::Exist));

    let (status, body) = serve_stale(&backend, &upstream, error_predicates, None).await;

    assert_eq!(status, CacheStatus::Stale);
    assert_eq!(body, "stale");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(entry(&backend, &key), stored);
}

/// A background refresh that succeeds replaces the stale entry with the
/// upstream response.
#[tokio::test]
async fn a_successful_background_refresh_replaces_the_stale_entry() {
    let backend = Arc::new(MockBackend::new());
    let key = neutral_key(get("/users/1")).await;
    store(&backend, &key, "stale", Freshness::Stale).await;
    backend.reset_counters();
    let upstream = HttpUpstream::new(StatusCode::OK, "fresh");

    let (status, body) = serve_stale(&backend, &upstream, Never::new(), None).await;

    assert_eq!(status, CacheStatus::Stale);
    assert_eq!(body, "stale");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.write_count(), 1);
    assert_eq!(stored_body(&backend, &key).await.unwrap(), "fresh");
}

/// A background refresh writes the key in the scope and the version of its
/// future; the unscoped key stays absent.
#[tokio::test]
async fn a_background_refresh_writes_in_the_key_scope_of_its_future() {
    let backend = Arc::new(MockBackend::new());
    let unscoped = neutral_key(get("/users/1")).await;
    let scoped = unscoped.clone().scoped(KeyScope::name("users"), 3);
    store(&backend, &scoped, "stale", Freshness::Stale).await;
    backend.reset_counters();
    let upstream = HttpUpstream::new(StatusCode::OK, "fresh");

    let (status, body) = serve_stale(
        &backend,
        &upstream,
        Never::new(),
        Some((KeyScope::name("users"), 3)),
    )
    .await;

    // The future read the stale entry in its scope
    assert_eq!(status, CacheStatus::Stale);
    assert_eq!(body, "stale");
    assert_eq!(upstream.calls(), 1);
    assert_eq!(backend.write_count(), 1);
    assert_eq!(stored_body(&backend, &scoped).await.unwrap(), "fresh");
    assert_eq!(entry(&backend, &unscoped), None);
}
