//! An endpoint applies all its predicates. Their order does not change the decision.
//!
//! The configurations are the examples of
//! <https://github.com/hit-box/hitbox/issues/331>, each in both orders.

use bytes::Bytes;
use hitbox::predicate::PredicateResult;
use hitbox_configuration::{ConfigEndpoint, Endpoint};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use http_body_util::Full;

type Body = Full<Bytes>;

fn build(yaml: &str) -> Endpoint<Body, Body> {
    serde_saphyr::from_str::<ConfigEndpoint>(yaml)
        .expect("the YAML is valid")
        .into_endpoint()
        .expect("the configuration is valid")
}

/// Gives the decision for a request and the body as the predicates left it.
async fn check_request(
    endpoint: &Endpoint<Body, Body>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &'static str,
) -> (bool, BufferedBody<Body>) {
    let mut request = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = CacheableHttpRequest::from_request(
        request
            .body(BufferedBody::Passthrough(Full::from(body)))
            .unwrap(),
    );
    let (cacheable, request) = match endpoint.request_predicates.check(request).await {
        PredicateResult::Cacheable(request) => (true, request),
        PredicateResult::NonCacheable(request) => (false, request),
    };
    let (_parts, body) = request.into_parts();
    (cacheable, body)
}

async fn caches_request(
    endpoint: &Endpoint<Body, Body>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> bool {
    check_request(endpoint, method, uri, headers, "").await.0
}

async fn caches_response(endpoint: &Endpoint<Body, Body>, status: u16, content_type: &str) -> bool {
    let response = CacheableHttpResponse::from_response(
        http::Response::builder()
            .status(status)
            .header(http::header::CONTENT_TYPE, content_type)
            .body(BufferedBody::Passthrough(Full::default()))
            .unwrap(),
    );
    matches!(
        endpoint.response_predicates.check(response).await,
        PredicateResult::Cacheable(_)
    )
}

/// The endpoint must cache only `GET` requests for users and orders.
#[tokio::test]
async fn path_list_keeps_the_other_predicates() {
    let path_list_first = r"
request:
  - Path:
      in:
        - /users/{id}
        - /orders/{id}
  - Method: GET
policy:
  Enabled: {}
";
    let method_first = r"
request:
  - Method: GET
  - Path:
      in:
        - /users/{id}
        - /orders/{id}
policy:
  Enabled: {}
";

    for yaml in [path_list_first, method_first] {
        let endpoint = build(yaml);

        assert!(
            caches_request(&endpoint, "GET", "/users/1", &[]).await,
            "{yaml}"
        );
        assert!(
            caches_request(&endpoint, "GET", "/orders/7", &[]).await,
            "{yaml}"
        );
        assert!(
            !caches_request(&endpoint, "GET", "/books/1", &[]).await,
            "{yaml}"
        );
        assert!(
            !caches_request(&endpoint, "DELETE", "/users/1", &[]).await,
            "{yaml}"
        );
    }
}

/// The endpoint must cache only `GET` requests that ask for the cache with a query
/// parameter or a header.
#[tokio::test]
async fn request_or_keeps_the_other_predicates() {
    let or_first = r#"
request:
  And:
    - Or:
        - Query:
            cache: "true"
        - Header:
            x-cache: "on"
    - Method: GET
policy:
  Enabled: {}
"#;
    let method_first = r#"
request:
  And:
    - Method: GET
    - Or:
        - Query:
            cache: "true"
        - Header:
            x-cache: "on"
policy:
  Enabled: {}
"#;

    for yaml in [or_first, method_first] {
        let endpoint = build(yaml);

        assert!(
            caches_request(&endpoint, "GET", "/orders?cache=true", &[]).await,
            "{yaml}"
        );
        assert!(
            caches_request(&endpoint, "GET", "/orders", &[("x-cache", "on")]).await,
            "{yaml}"
        );
        assert!(
            !caches_request(&endpoint, "GET", "/orders", &[]).await,
            "{yaml}"
        );
        assert!(
            !caches_request(&endpoint, "POST", "/orders?cache=true", &[]).await,
            "{yaml}"
        );
    }
}

/// The endpoint must cache only `GET` requests that have no `Authorization` header.
#[tokio::test]
async fn not_keeps_the_other_predicates() {
    let not_first = r"
request:
  And:
    - Not:
        Header:
          authorization:
            exist: true
    - Method: GET
policy:
  Enabled: {}
";
    let method_first = r"
request:
  And:
    - Method: GET
    - Not:
        Header:
          authorization:
            exist: true
policy:
  Enabled: {}
";

    for yaml in [not_first, method_first] {
        let endpoint = build(yaml);

        assert!(
            caches_request(&endpoint, "GET", "/users/1", &[]).await,
            "{yaml}"
        );
        assert!(
            !caches_request(
                &endpoint,
                "GET",
                "/users/1",
                &[("authorization", "Bearer abc")]
            )
            .await,
            "{yaml}"
        );
        assert!(
            !caches_request(&endpoint, "DELETE", "/users/1", &[]).await,
            "{yaml}"
        );
    }
}

/// The endpoint must cache only `200` responses that are JSON or plain text.
#[tokio::test]
async fn response_or_keeps_the_other_predicates() {
    let status_first = r"
response:
  And:
    - Status: 200
    - Or:
        - Header: {content-type: application/json}
        - Header: {content-type: text/plain}
policy:
  Enabled: {}
";
    let or_first = r"
response:
  And:
    - Or:
        - Header: {content-type: application/json}
        - Header: {content-type: text/plain}
    - Status: 200
policy:
  Enabled: {}
";

    for yaml in [status_first, or_first] {
        let endpoint = build(yaml);

        assert!(
            caches_response(&endpoint, 200, "application/json").await,
            "{yaml}"
        );
        assert!(
            caches_response(&endpoint, 200, "text/plain").await,
            "{yaml}"
        );
        assert!(
            !caches_response(&endpoint, 200, "text/html").await,
            "{yaml}"
        );
        assert!(
            !caches_response(&endpoint, 500, "application/json").await,
            "{yaml}"
        );
    }
}

/// A request that a `Path` list, an `Or` or a `Not` rejects does not get to the `Body`
/// predicate after it: its body stays unread.
#[tokio::test]
async fn rejected_request_keeps_its_body_unread() {
    let path_list = r"
request:
  - Path:
      in:
        - /cached
  - Body:
      eq: hello
policy:
  Enabled: {}
";
    let or = r"
request:
  And:
    - Or:
        - Path: /cached
        - Path: /other
    - Body:
        eq: hello
policy:
  Enabled: {}
";
    let not = r"
request:
  And:
    - Not:
        Path: /upload
    - Body:
        eq: hello
policy:
  Enabled: {}
";

    for yaml in [path_list, or, not] {
        let endpoint = build(yaml);

        let (cacheable, body) = check_request(&endpoint, "POST", "/upload", &[], "hello").await;
        assert!(!cacheable, "{yaml}");
        assert!(matches!(body, BufferedBody::Passthrough(_)), "{yaml}");

        // The `Body` predicate applies to a request that passes
        let (cacheable, _) = check_request(&endpoint, "POST", "/cached", &[], "hello").await;
        assert!(cacheable, "{yaml}");
        let (cacheable, _) = check_request(&endpoint, "POST", "/cached", &[], "bye").await;
        assert!(!cacheable, "{yaml}");
    }
}
