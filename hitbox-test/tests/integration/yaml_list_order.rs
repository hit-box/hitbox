//! A YAML endpoint whose cheap predicates come first does not read the body of a
//! request for another endpoint, so it cannot keep that endpoint from caching.

use axum::Router;
use axum::body::Body;
use axum::routing::any;
use hitbox::SelectiveConfig;
use hitbox_configuration::ConfigEndpoints;
use hitbox_http::DEFAULT_CACHE_STATUS_HEADER;
use hitbox_moka::MokaBackend;
use hitbox_tower::Cache;
use http::Request;
use tower::ServiceExt;

const ENDPOINTS: &str = "
- name: search
  request:
    - Method: POST
    - Path: /search
    - Body: {jq: .q}
  extractors:
    - Path: /search
  policy:
    Enabled: {ttl: 60s}
- name: forms
  request:
    - Method: POST
    - Path: /form
  extractors:
    - Path: /form
  policy:
    Enabled: {ttl: 60s}
";

/// The body is not JSON: the jq predicate of `search` would fail on it, and a
/// failed predicate stops the search for an endpoint.
#[tokio::test]
async fn a_body_predicate_listed_last_leaves_other_endpoints_alone() {
    let endpoints = serde_saphyr::from_str::<ConfigEndpoints>(ENDPOINTS)
        .unwrap()
        .into_endpoints::<Body, Body>()
        .unwrap();
    let layer = Cache::builder()
        .backend(MokaBackend::builder().max_entries(100).build())
        .config(SelectiveConfig::new(endpoints))
        .build();
    let router = Router::new()
        .route("/form", any(|| async { "ok" }))
        .layer(layer);

    for expected in ["MISS", "HIT"] {
        let request = Request::post("/form").body(Body::from("a=1")).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.headers()[DEFAULT_CACHE_STATUS_HEADER], expected);
    }
}
