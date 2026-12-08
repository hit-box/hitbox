//! The YAML examples of the READMEs load, and they do what the READMEs say.

use std::num::NonZeroU8;
use std::time::Duration;

use bytes::Bytes;
use hitbox::SelectiveConfig;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::predicate::PredicateResult;
use hitbox_configuration::backend::{
    BackendConfig, Compression, KeyFormat, KeySerialization, Moka, ValueFormat, ValueSerialization,
};
use hitbox_configuration::{Backend, ConfigEndpoints, Endpoint, parse_config};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use hitbox_tower::Cache;
use http_body_util::Empty;
use serde::Deserialize;

const ROOT_README: &str = include_str!("../../../README.md");
const CONFIGURATION_README: &str = include_str!("../../../hitbox-configuration/README.md");

type Body = Empty<Bytes>;

/// The file layout that the READMEs show.
#[derive(Deserialize)]
struct Config {
    backend: Backend,
    endpoints: ConfigEndpoints,
}

/// Gives the text of the `yaml` code block of a README.
fn yaml_example(readme: &str) -> &str {
    let mut blocks = readme.split("```yaml\n").skip(1);
    let block = blocks.next().expect("the README has a `yaml` block");
    assert!(
        blocks.next().is_none(),
        "the README has a second `yaml` block: add a test for it"
    );
    let (yaml, _rest) = block
        .split_once("```")
        .expect("the `yaml` block has an end");
    yaml
}

/// Loads the example of a README: the backend description and the one endpoint.
fn load(readme: &str) -> (Backend, Endpoint<Body, Body>) {
    let config: Config =
        parse_config(yaml_example(readme)).expect("the example is a valid configuration file");
    let mut endpoints = config
        .endpoints
        .into_endpoints()
        .expect("the endpoints of the example are valid");
    assert_eq!(endpoints.len(), 1, "the example has one endpoint");
    (config.backend, endpoints.remove(0))
}

/// The Moka backend of the examples. Only the value format is different.
fn moka(value: ValueFormat) -> Backend {
    Backend::Moka(BackendConfig {
        key: KeyFormat {
            format: KeySerialization::Bitcode,
        },
        value,
        backend: Moka {
            max_capacity: 10_000,
            label: None,
        },
    })
}

fn request(method: &str, uri: &str) -> CacheableHttpRequest<Body> {
    CacheableHttpRequest::from_request(
        http::Request::builder()
            .method(method)
            .uri(uri)
            .body(BufferedBody::Passthrough(Body::new()))
            .unwrap(),
    )
}

async fn caches_request(endpoint: &Endpoint<Body, Body>, method: &str, uri: &str) -> bool {
    matches!(
        endpoint
            .request_predicates
            .check(request(method, uri))
            .await,
        PredicateResult::Cacheable(_)
    )
}

async fn caches_response(endpoint: &Endpoint<Body, Body>, status: u16) -> bool {
    let response = CacheableHttpResponse::from_response(
        http::Response::builder()
            .status(status)
            .body(BufferedBody::Passthrough(Body::new()))
            .unwrap(),
    );
    matches!(
        endpoint.response_predicates.check(response).await,
        PredicateResult::Cacheable(_)
    )
}

/// Gives the parts of the cache key as `name=value`, in alphabetical order.
async fn key_parts(endpoint: &Endpoint<Body, Body>, method: &str, uri: &str) -> Vec<String> {
    let (_request, key) = endpoint
        .extractors
        .get(request(method, uri))
        .await
        .into_cache_key();
    let mut parts: Vec<String> = key
        .parts()
        .map(|part| format!("{}={}", part.key(), part.value().unwrap_or_default()))
        .collect();
    parts.sort();
    parts
}

fn enabled(endpoint: &Endpoint<Body, Body>) -> &hitbox::policy::EnabledCacheConfig {
    match endpoint.policy.as_ref() {
        PolicyConfig::Enabled(policy) => policy,
        PolicyConfig::Disabled => panic!("the example enables the cache"),
    }
}

/// `hitbox-configuration/README.md`: the endpoint caches the response to
/// `GET /api/users/{id}` when its status is 2xx. The cache key holds the method
/// and the `id`. An entry lives for five minutes.
#[tokio::test]
async fn configuration_readme_example_does_what_the_readme_says() {
    let (backend, endpoint) = load(CONFIGURATION_README);

    assert_eq!(endpoint.name.as_deref(), Some("user-by-id"));
    assert!(caches_request(&endpoint, "GET", "/api/users/42").await);
    assert!(!caches_request(&endpoint, "POST", "/api/users/42").await);
    assert!(!caches_request(&endpoint, "GET", "/api/orders/42").await);
    assert!(caches_response(&endpoint, 200).await);
    assert!(caches_response(&endpoint, 204).await);
    assert!(!caches_response(&endpoint, 500).await);
    assert_eq!(
        key_parts(&endpoint, "GET", "/api/users/42").await,
        ["id=42", "method=GET"]
    );

    let policy = enabled(&endpoint);
    assert_eq!(policy.ttl, Some(Duration::from_secs(5 * 60)));
    assert_eq!(policy.stale, None);

    assert_eq!(
        backend,
        moka(ValueFormat {
            format: ValueSerialization::MessagePack,
            compression: Compression::Disabled,
        })
    );

    // The last line of the README example: the `Cache` layer takes both
    let backend = backend
        .into_backend()
        .expect("hitbox-test turns on the `moka` feature");
    let _layer = Cache::builder()
        .backend(backend)
        .config(SelectiveConfig::new(vec![endpoint]))
        .build();
}

/// `README.md`: the endpoint caches the response to `GET /api/authors/{author_id}`
/// when its status is 2xx. An entry becomes stale after one minute and lives
/// for five minutes.
#[tokio::test]
async fn root_readme_example_loads() {
    let (backend, endpoint) = load(ROOT_README);

    assert_eq!(endpoint.name.as_deref(), Some("author"));
    assert!(caches_request(&endpoint, "GET", "/api/authors/7?page=2").await);
    assert!(!caches_request(&endpoint, "POST", "/api/authors/7").await);
    assert!(caches_response(&endpoint, 200).await);
    assert!(!caches_response(&endpoint, 500).await);
    assert_eq!(
        key_parts(&endpoint, "GET", "/api/authors/7?page=2").await,
        ["author_id=7", "method=GET", "page=2"]
    );

    let policy = enabled(&endpoint);
    assert_eq!(policy.ttl, Some(Duration::from_secs(5 * 60)));
    assert_eq!(policy.stale, Some(Duration::from_secs(60)));
    assert_eq!(policy.policy.stale, StalePolicy::OffloadRevalidate);
    assert_eq!(policy.concurrency.map(NonZeroU8::get), Some(1));

    // The backend is not built here: Zstd needs the `zstd` feature of
    // hitbox-configuration, and hitbox-test does not turn it on
    assert_eq!(
        backend,
        moka(ValueFormat {
            format: ValueSerialization::MessagePack,
            compression: Compression::Zstd { level: 3 },
        })
    );
}
