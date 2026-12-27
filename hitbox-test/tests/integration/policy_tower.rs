//! End to end through the tower layer, whose service runs the selective cache
//! future, with an axum router as the upstream: an upstream error is served and
//! not stored, a stale entry outlives a failed refresh, a request that a predicate
//! cannot evaluate bypasses the cache, and an endpoint name and version scope the
//! stored key.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::routing::any;
use hitbox::backend::CacheBackend;
use hitbox::offload::OffloadManager;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::{
    CacheContext, CacheKey, CacheableResponse, Extractor, ExtractorRejected, KeyParts, KeyScope,
    SelectiveConfig,
};
use hitbox_configuration::{Endpoint, EndpointBuilder};
use hitbox_http::predicates::body::{BodyPredicate, JqExpression, JqOperation, Operation};
use hitbox_http::predicates::{NeutralRequestPredicate, NeutralResponsePredicate};
use hitbox_http::{CacheableHttpRequest, CacheableHttpResponse, DEFAULT_CACHE_STATUS_HEADER};
use hitbox_test::mock_backend::MockBackend;
use hitbox_tower::Cache;
use http::{Request, StatusCode};
use tower::limit::ConcurrencyLimitLayer;
use tower::{Service as _, ServiceBuilder, ServiceExt};

/// The upstream: counts its calls and answers with the status and body that the
/// test set last.
#[derive(Clone)]
struct Origin {
    calls: Arc<AtomicUsize>,
    answer: Arc<Mutex<(StatusCode, &'static str)>>,
}

impl Origin {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            answer: Arc::new(Mutex::new((StatusCode::OK, "first"))),
        }
    }

    fn answer(&self, status: StatusCode, body: &'static str) {
        *self.answer.lock().unwrap() = (status, body);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

async fn handle(State(origin): State<Origin>) -> (StatusCode, &'static str) {
    origin.calls.fetch_add(1, Ordering::SeqCst);
    *origin.answer.lock().unwrap()
}

/// A key extractor that counts its calls and gives every request a key without
/// parts.
struct CountingExtractor(Arc<AtomicUsize>);

#[async_trait]
impl Extractor for CountingExtractor {
    type Subject = CacheableHttpRequest<Body>;

    async fn get(
        &self,
        subject: Self::Subject,
    ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(KeyParts::new(subject))
    }
}

/// An endpoint that caches every request, keyed by its method and path, and
/// every response that is not an upstream error, for a minute.
fn endpoint() -> EndpointBuilder<Body, Body> {
    Endpoint::builder()
        .request_predicate(NeutralRequestPredicate::new())
        .response_predicate(NeutralResponsePredicate::new())
        .policy(PolicyConfig::builder().ttl(Duration::from_secs(60)).build())
}

fn jq(expression: &str, operation: JqOperation) -> Operation {
    Operation::Jq {
        filter: JqExpression::compile(expression).unwrap(),
        operation,
    }
}

fn get() -> Request<Body> {
    Request::get("/items").body(Body::empty()).unwrap()
}

fn post(body: &'static str) -> Request<Body> {
    Request::post("/items").body(Body::from(body)).unwrap()
}

/// What the client got.
struct Answer {
    status: StatusCode,
    cache_status: String,
    body: String,
}

/// The upstream behind the cache layer of `endpoints`, on a backend that counts
/// its reads and writes.
struct Service {
    origin: Origin,
    backend: MockBackend,
    offload: OffloadManager,
    router: Router,
}

impl Service {
    fn new(endpoints: Vec<Endpoint<Body, Body>>) -> Self {
        let origin = Origin::new();
        let backend = MockBackend::new();
        let offload = OffloadManager::with_defaults();
        let cache = Cache::builder()
            .backend(backend.clone())
            .config(SelectiveConfig::new(endpoints))
            .offload(offload.clone())
            .build();
        let router = Router::new()
            .route("/items", any(handle))
            .layer(cache)
            .with_state(origin.clone());
        Self {
            origin,
            backend,
            offload,
            router,
        }
    }

    /// Sends `request`; a background refresh that it started has finished when
    /// this returns.
    async fn send(&self, request: Request<Body>) -> Answer {
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert!(
            self.offload.wait_all_timeout(Duration::from_secs(10)).await,
            "the background tasks must finish"
        );
        let status = response.status();
        let cache_status = response
            .headers()
            .get(DEFAULT_CACHE_STATUS_HEADER)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Answer {
            status,
            cache_status,
            body: String::from_utf8(body.to_vec()).unwrap(),
        }
    }

    /// The keys that the backend holds.
    fn stored_keys(&self) -> Vec<CacheKey> {
        self.backend
            .cache
            .iter()
            .map(|entry| entry.key().clone())
            .collect()
    }

    /// The body of the response stored at `key`.
    async fn stored_body(&self, key: &CacheKey) -> Option<String> {
        let mut ctx = CacheContext::default().boxed();
        let cached = self
            .backend
            .get::<CacheableHttpResponse<Body>>(key, &mut ctx)
            .await
            .unwrap()?;
        let response = CacheableHttpResponse::<Body>::from_cached(cached.into_inner()).await;
        let Ok(collected) = response.into_response().into_body().collect().await else {
            panic!("the stored body must read");
        };
        Some(String::from_utf8(collected.data.to_vec()).unwrap())
    }
}

/// A 5xx is served as the upstream sent it, and not stored: the next request
/// goes to the upstream again.
#[tokio::test]
async fn a_server_error_is_served_and_not_stored() {
    let service = Service::new(vec![endpoint().build()]);
    service
        .origin
        .answer(StatusCode::SERVICE_UNAVAILABLE, "down");

    let answer = service.send(get()).await;

    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.body, "down");
    assert_eq!(service.backend.write_count(), 0);
    assert_eq!(service.backend.cache_entry_count(), 0);

    service.send(get()).await;
    assert_eq!(service.origin.calls(), 2);
}

/// A jq error predicate on `.errors` makes a 200 with `errors` in its body an
/// upstream error, served and not stored; a 200 without `errors` is stored.
#[tokio::test]
async fn a_jq_error_predicate_keeps_a_200_with_errors_out_of_the_cache() {
    let errors = NeutralResponsePredicate::new().body(jq(".errors", JqOperation::Exist));
    let service = Service::new(vec![endpoint().error_predicate(errors).build()]);

    service
        .origin
        .answer(StatusCode::OK, r#"{"errors": ["timeout"]}"#);
    let answer = service.send(get()).await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, r#"{"errors": ["timeout"]}"#);
    assert_eq!(service.backend.write_count(), 0);
    assert_eq!(service.backend.cache_entry_count(), 0);

    service.origin.answer(StatusCode::OK, r#"{"items": [1]}"#);
    let answer = service.send(get()).await;

    assert_eq!(answer.body, r#"{"items": [1]}"#);
    assert_eq!(service.backend.write_count(), 1);
    let keys = service.stored_keys();
    assert_eq!(keys.len(), 1);
    assert_eq!(
        service.stored_body(&keys[0]).await.as_deref(),
        Some(r#"{"items": [1]}"#)
    );
}

/// A stale entry whose refresh gets a 5xx stays in the cache, with the
/// synchronous and with the background refresh; a later refresh that gets a 200
/// replaces it.
#[tokio::test]
async fn a_stale_entry_whose_refresh_gets_a_server_error_stays() {
    for (stale_policy, served) in [
        // The request waits for the refresh and gets the 5xx
        (
            StalePolicy::Revalidate,
            (StatusCode::SERVICE_UNAVAILABLE, "MISS", "down"),
        ),
        // The request gets the stale entry, the refresh runs in the background
        (
            StalePolicy::OffloadRevalidate,
            (StatusCode::OK, "STALE", "first"),
        ),
    ] {
        // Every entry is stale as soon as it is written
        let policy = PolicyConfig::builder()
            .ttl(Duration::from_secs(60))
            .stale(Duration::ZERO)
            .stale_policy(stale_policy)
            .build();
        let service = Service::new(vec![endpoint().policy(policy).build()]);
        service.send(get()).await;
        let keys = service.stored_keys();
        assert_eq!(keys.len(), 1, "{stale_policy:?}");
        service.backend.reset_counters();

        service
            .origin
            .answer(StatusCode::SERVICE_UNAVAILABLE, "down");
        let answer = service.send(get()).await;

        let (status, cache_status, body) = served;
        assert_eq!(answer.status, status, "{stale_policy:?}");
        assert_eq!(answer.cache_status, cache_status, "{stale_policy:?}");
        assert_eq!(answer.body, body, "{stale_policy:?}");
        // The request read the stale entry, and the refresh ran and got the 5xx
        assert_eq!(service.backend.read_hit_count(), 1, "{stale_policy:?}");
        assert_eq!(service.origin.calls(), 2, "{stale_policy:?}");
        assert_eq!(service.backend.write_count(), 0, "{stale_policy:?}");
        assert_eq!(
            service.stored_body(&keys[0]).await.as_deref(),
            Some("first"),
            "{stale_policy:?}"
        );

        // The entry was refreshable: a refresh that gets a 200 replaces it
        service.origin.answer(StatusCode::OK, "second");
        service.send(get()).await;
        assert_eq!(
            service.stored_body(&keys[0]).await.as_deref(),
            Some("second"),
            "{stale_policy:?}"
        );
    }
}

/// A request body that a jq request predicate cannot read bypasses the cache:
/// the request goes to the upstream, nothing is read or stored, and the broader
/// endpoint after it is not tried.
#[tokio::test]
async fn a_failing_request_predicate_bypasses_the_cache_without_trying_a_broader_endpoint() {
    let search = Arc::new(AtomicUsize::new(0));
    let everything = Arc::new(AtomicUsize::new(0));
    let service = Service::new(vec![
        endpoint()
            .name("search")
            .request_predicate(
                NeutralRequestPredicate::new().body(jq(".query", JqOperation::Exist)),
            )
            .extractor(CountingExtractor(search.clone()))
            .build(),
        endpoint()
            .name("everything")
            .extractor(CountingExtractor(everything.clone()))
            .build(),
    ]);

    let answer = service.send(post("not json")).await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, "first");
    assert_eq!(service.origin.calls(), 1);
    assert_eq!(search.load(Ordering::SeqCst), 0);
    assert_eq!(
        everything.load(Ordering::SeqCst),
        0,
        "the broader endpoint must not be tried"
    );
    assert_eq!(service.backend.read_count(), 0);
    assert_eq!(service.backend.write_count(), 0);
    assert_eq!(service.backend.cache_entry_count(), 0);
}

/// The name and version of an endpoint scope the key that it stores, and an
/// identical request reads that key: it is a hit.
#[tokio::test]
async fn an_endpoint_name_and_version_scope_the_stored_key() {
    let service = Service::new(vec![endpoint().name("items").version(7).build()]);

    let first = service.send(get()).await;

    assert_eq!(first.cache_status, "MISS");
    let keys = service.stored_keys();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].scope(), &KeyScope::name("items"));
    assert_eq!(keys[0].scope_version(), 7);

    let second = service.send(get()).await;

    assert_eq!(second.cache_status, "HIT");
    assert_eq!(second.body, "first");
    assert_eq!(service.origin.calls(), 1);
    assert_eq!(service.backend.read_hit_count(), 1);
}

/// Tower allows a call only on the instance that `poll_ready` made ready, and a
/// clone can be not ready: a clone of `ConcurrencyLimit` has no permit and panics.
#[tokio::test]
async fn the_upstream_instance_that_is_ready_gets_the_request() {
    let cache = Cache::builder()
        .backend(MockBackend::new())
        .config(SelectiveConfig::new(vec![endpoint().build()]))
        .build();
    let mut service = ServiceBuilder::new()
        .layer(cache)
        .layer(ConcurrencyLimitLayer::new(1))
        .service(Router::new().route("/items", any(|| async { "first" })));

    for expected in ["MISS", "HIT"] {
        let response = service.ready().await.unwrap().call(get()).await.unwrap();
        assert_eq!(response.headers()[DEFAULT_CACHE_STATUS_HEADER], expected);
    }
}
