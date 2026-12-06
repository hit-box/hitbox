//! The YAML examples of the READMEs load, and they do what the READMEs say.

use std::num::NonZeroU8;
use std::time::Duration;

use hitbox::SelectiveConfig;
use hitbox::policy::StalePolicy;
use hitbox_configuration::backend::{Compression, ValueFormat, ValueSerialization};
use hitbox_tower::Cache;

use super::doc_examples::{
    caches_request, caches_response, enabled, key_parts, load, moka, yaml_blocks,
};

const ROOT_README: &str = include_str!("../../../README.md");
const CONFIGURATION_README: &str = include_str!("../../../hitbox-configuration/README.md");

/// Gives the text of the `yaml` code block of a README.
fn yaml_example(readme: &str) -> &str {
    match yaml_blocks(readme)[..] {
        [yaml] => yaml,
        [] => panic!("the README has no `yaml` block"),
        _ => panic!("the README has more than one `yaml` block: add a test for each"),
    }
}

/// `hitbox-configuration/README.md`: the endpoint caches the response to
/// `GET /api/users/{id}` when its status is 2xx. The cache key holds the method
/// and the `id`. An entry lives for five minutes.
#[tokio::test]
async fn configuration_readme_example_does_what_the_readme_says() {
    let (backend, endpoint) = load(yaml_example(CONFIGURATION_README));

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
    let (backend, endpoint) = load(yaml_example(ROOT_README));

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
