use std::error::Error as _;
use std::sync::Arc;

use bytes::Bytes;
use hitbox::config::CacheConfig;
use hitbox::predicate::{Predicate, PredicateResult};
use hitbox::tag::NeutralTagExtractor;
use hitbox::{CacheableResponse, EntityPolicyConfig, ResponseCachePolicy};
use hitbox_configuration::{ConfigEndpoint, ConfigEndpoints, ConfigError, Endpoint};
use hitbox_http::predicates::NeutralResponsePredicate;
use hitbox_http::predicates::response::StatusCodePredicate;
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use http::{Request as HttpRequest, Response as HttpResponse, StatusCode};
use http_body_util::Empty;

type ReqBody = Empty<Bytes>;
type ResBody = Empty<Bytes>;

#[test]
fn test_single_endpoint_with_name() {
    let yaml_input = r"
name: my-endpoint
request:
- Method: GET
policy:
  Enabled:
    ttl: 60s
";
    let config: ConfigEndpoint = serde_saphyr::from_str(yaml_input).unwrap();
    assert_eq!(config.name, Some("my-endpoint".to_string()));
}

#[test]
fn test_single_endpoint_without_name() {
    let yaml_input = r"
request:
- Method: GET
policy:
  Enabled:
    ttl: 60s
";
    let config: ConfigEndpoint = serde_saphyr::from_str(yaml_input).unwrap();
    assert_eq!(config.name, None);
}

#[test]
fn test_parse_multi_endpoint_list() {
    let yaml_input = r"
- name: users
  request:
    - Method: GET
    - Path: /api/users/{id}
  response:
    - Status: 200
  extractors:
    - Method: ~
    - Path: '/api/users/{id}'
  policy:
    Enabled:
      ttl: 300s

- name: orders
  request:
    - Method: POST
    - Path: /api/orders
  policy:
    Enabled:
      ttl: 60s

- request:
    - Method: GET
  policy:
    Enabled:
      ttl: 30s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    assert_eq!(config.len(), 3);
    assert_eq!(config.endpoints[0].name, Some("users".to_string()));
    assert_eq!(config.endpoints[1].name, Some("orders".to_string()));
    assert_eq!(config.endpoints[2].name, None);
}

#[test]
fn test_into_endpoints_count() {
    let yaml_input = r"
- request:
    - Method: GET
  policy:
    Enabled:
      ttl: 60s
- request:
    - Method: POST
  policy:
    Enabled:
      ttl: 120s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    assert_eq!(endpoints.len(), 2);
}

#[test]
fn test_into_endpoints_order_preservation() {
    let yaml_input = r"
- policy:
    Enabled:
      ttl: 10s
- policy:
    Enabled:
      ttl: 20s
- policy:
    Enabled:
      ttl: 30s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    assert_eq!(endpoints.len(), 3);

    // Verify order matches YAML order via policy TTL
    use hitbox::policy::PolicyConfig;
    use std::time::Duration;
    for (i, expected_secs) in [10, 20, 30].iter().enumerate() {
        match endpoints[i].policy.as_ref() {
            PolicyConfig::Enabled(cfg) => {
                assert_eq!(cfg.ttl, Some(Duration::from_secs(*expected_secs)));
            }
            PolicyConfig::Disabled => panic!("Expected Enabled policy for endpoint {}", i),
        }
    }
}

#[test]
fn test_single_element_list() {
    let yaml_input = r"
- request:
    - Method: GET
  policy:
    Enabled:
      ttl: 60s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    assert_eq!(endpoints.len(), 1);
}

#[test]
fn test_name_propagates_to_endpoint() {
    let yaml_input = r"
- name: my-cached-endpoint
  request:
    - Method: GET
  policy:
    Enabled:
      ttl: 60s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    assert_eq!(endpoints[0].name, Some("my-cached-endpoint".to_string()));
}

#[test]
fn test_empty_list() {
    let yaml_input = "[]";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    assert!(endpoints.is_empty());
}

#[test]
fn test_endpoint_builder_sets_name() {
    let endpoint: Endpoint<ReqBody, ResBody> = Endpoint::builder().name("custom-name").build();
    assert_eq!(endpoint.name, Some("custom-name".to_string()));
}

#[test]
fn test_endpoint_builder_without_name_defaults_to_none() {
    let endpoint: Endpoint<ReqBody, ResBody> = Endpoint::builder().build();
    assert_eq!(endpoint.name, None);
}

#[test]
fn test_into_endpoints_error_includes_index_and_name() {
    // Second entry has a malformed HTTP method that fails during conversion.
    let yaml_input = r#"
- name: good-endpoint
  request:
    - Method: GET
  policy:
    Enabled:
      ttl: 60s
- name: broken-endpoint
  request:
    - Method: "INVALID METHOD"
  policy:
    Enabled:
      ttl: 60s
"#;
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let err = config
        .into_endpoints::<ReqBody, ResBody>()
        .expect_err("conversion should fail on invalid HTTP method");

    match err {
        ConfigError::EndpointAt {
            index,
            name,
            source,
        } => {
            assert_eq!(index, 1);
            assert_eq!(name, Some("broken-endpoint".to_string()));
            assert!(matches!(*source, ConfigError::InvalidMethod(..)));
        }
        other => panic!("expected ConfigError::EndpointAt, got: {other:?}"),
    }
}

#[test]
fn test_into_endpoints_error_message_names_endpoint_once() {
    let yaml_input = r#"
- name: good-endpoint
  request:
    - Method: GET
  policy:
    Enabled:
      ttl: 60s
- name: broken-endpoint
  request:
    - Method: "INVALID METHOD"
  policy:
    Enabled:
      ttl: 60s
"#;
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let err = config
        .into_endpoints::<ReqBody, ResBody>()
        .expect_err("conversion should fail on invalid HTTP method");

    // The inner error is reported through `source()`, not repeated in the message.
    assert_eq!(
        err.to_string(),
        "Invalid endpoint at index 1 (`broken-endpoint`)"
    );
    let source = err.source().expect("EndpointAt carries the inner error");
    assert_eq!(source.to_string(), "Invalid HTTP method: INVALID METHOD");
}

#[test]
fn test_into_endpoints_error_message_without_name() {
    let yaml_input = r#"
- request:
    - Method: "INVALID METHOD"
  policy:
    Enabled:
      ttl: 60s
"#;
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let err = config
        .into_endpoints::<ReqBody, ResBody>()
        .expect_err("conversion should fail on invalid HTTP method");

    assert_eq!(err.to_string(), "Invalid endpoint at index 0");
}

/// Each listed endpoint keeps its own request predicates, so a request the
/// first entry rejects can still be cached by a later one.
#[tokio::test]
async fn test_into_endpoints_keeps_per_endpoint_predicates() {
    let yaml_input = r#"
- name: users
  request:
    - Method: GET
    - Path: "/api/users/{id}"
  policy:
    Enabled:
      ttl: 60s
- name: orders
  request:
    - Method: POST
    - Path: /api/orders
  policy:
    Enabled:
      ttl: 300s
"#;
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();
    let order_request = || {
        CacheableHttpRequest::from_request(
            HttpRequest::builder()
                .method("POST")
                .uri("/api/orders")
                .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
                .unwrap(),
        )
    };

    let users = endpoints[0]
        .request_predicates
        .check(order_request())
        .await
        .unwrap();
    assert!(matches!(users, PredicateResult::NonCacheable(_)));
    let orders = endpoints[1]
        .request_predicates
        .check(order_request())
        .await
        .unwrap();
    assert!(matches!(orders, PredicateResult::Cacheable(_)));
}

#[test]
fn test_endpoint_name_and_version_scope_its_cache_keys() {
    let yaml_input = r"
- name: users
  version: 3
  policy:
    Enabled:
      ttl: 60s
- policy:
    Enabled:
      ttl: 60s
";
    let config: ConfigEndpoints = serde_saphyr::from_str(yaml_input).unwrap();
    let endpoints = config.into_endpoints::<ReqBody, ResBody>().unwrap();

    assert_eq!(CacheConfig::namespace(&endpoints[0]), "users");
    assert_eq!(CacheConfig::version(&endpoints[0]), 3);
    // Without a name the selective cache uses the position of the endpoint
    assert_eq!(CacheConfig::namespace(&endpoints[1]), "");
    assert_eq!(CacheConfig::version(&endpoints[1]), 0);

    let endpoint: Endpoint<ReqBody, ResBody> =
        Endpoint::builder().name("orders").version(2).build();
    assert_eq!(CacheConfig::namespace(&endpoint), "orders");
    assert_eq!(CacheConfig::version(&endpoint), 2);
}

#[test]
fn test_endpoint_version_zero_is_not_serialized() {
    let endpoint = ConfigEndpoint::default();
    let yaml = serde_saphyr::to_string(&endpoint).unwrap();
    assert!(!yaml.contains("version"), "{yaml}");

    let endpoint = ConfigEndpoint {
        version: 4,
        ..Default::default()
    };
    let yaml = serde_saphyr::to_string(&endpoint).unwrap();
    let parsed: ConfigEndpoint = serde_saphyr::from_str(&yaml).unwrap();
    assert_eq!(parsed.version, 4);
}

fn response(status: StatusCode) -> CacheableHttpResponse<ResBody> {
    CacheableHttpResponse::from_response(
        HttpResponse::builder()
            .status(status)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    )
}

/// Without an error predicate only a 5xx is an upstream error, for a built
/// endpoint and for one read from YAML.
#[tokio::test]
async fn test_endpoint_error_predicates_default_to_never() {
    let built: Endpoint<ReqBody, ResBody> = Endpoint::builder().build();
    let config: ConfigEndpoint = serde_saphyr::from_str("policy: Disabled").unwrap();
    let parsed = config.into_endpoint::<ReqBody, ResBody>().unwrap();
    for endpoint in [built, parsed] {
        let result = endpoint
            .error_predicates()
            .check(response(StatusCode::TOO_MANY_REQUESTS))
            .await
            .unwrap();
        assert!(matches!(result, PredicateResult::NonCacheable(_)));
        assert!(format!("{:?}", endpoint.clone()).contains("error_predicates"));
    }
}

/// A response that the error predicate of an endpoint matches is an upstream
/// error: it is served and not stored.
#[tokio::test]
async fn test_endpoint_builder_sets_error_predicate() {
    let endpoint: Arc<Endpoint<ReqBody, ResBody>> = Arc::new(
        Endpoint::builder()
            .error_predicate(NeutralResponsePredicate::new().status(StatusCode::TOO_MANY_REQUESTS))
            .build(),
    );
    let policy = |status| {
        let endpoint = Arc::clone(&endpoint);
        async move {
            let (policy, _tags) = response(status)
                .cache_policy(
                    endpoint.response_predicates(),
                    endpoint.error_predicates(),
                    Some(NeutralTagExtractor::default()),
                    &EntityPolicyConfig::default(),
                )
                .await;
            policy
        }
    };
    assert!(matches!(
        policy(StatusCode::TOO_MANY_REQUESTS).await,
        ResponseCachePolicy::Error(_)
    ));
    assert!(matches!(
        policy(StatusCode::OK).await,
        ResponseCachePolicy::Cacheable(_)
    ));
}
