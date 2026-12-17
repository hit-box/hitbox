//! A composition from the configuration is a trait object. It keeps the creation
//! time, expiry, stale time and tags of an entry, so the entry expires and can be
//! invalidated like one in a backend built in Rust.

#![cfg(feature = "moka")]

use std::time::Duration;

use hitbox_backend::format::FormatExt;
use hitbox_configuration::backend::Backend;
use hitbox_core::tag::{CacheTag, CacheTags};
use hitbox_core::{CacheContext, CacheKey, CacheValue, EntityPolicyConfig};

const MOKA: &str =
    "{type: Moka, max_capacity: 1000, key: {format: Bitcode}, value: {format: Json}}";

#[tokio::test]
async fn composition_from_yaml_keeps_the_metadata_of_an_entry() {
    let flat = format!("{{type: Composition, l1: {MOKA}, l2: {MOKA}}}");
    let nested = format!("{{type: Composition, l1: {flat}, l2: {MOKA}}}");
    for yaml in [flat, nested] {
        let config: Backend = serde_saphyr::from_str(&yaml).unwrap();
        let backend = config.into_backend().unwrap();

        let payload = backend
            .value_format()
            .serialize(&"value".to_owned(), &CacheContext::default())
            .unwrap();
        let policy = EntityPolicyConfig {
            ttl: Some(Duration::from_secs(60)),
            stale_ttl: Some(Duration::from_secs(20)),
        };
        let value = CacheValue::from_config(payload, &policy).with_tags(CacheTags::new(
            vec![CacheTag::new("tenant=acme")],
            vec![CacheTag::new("product=8")],
        ));
        let key = CacheKey::from_str("id", "1");
        backend.write(&key, value.clone()).await.unwrap();

        let stored = backend.read(&key).await.unwrap().unwrap();
        assert_eq!(stored.created(), value.created(), "{yaml}");
        assert_eq!(stored.expire(), value.expire(), "{yaml}");
        assert_eq!(stored.stale(), value.stale(), "{yaml}");
        assert_eq!(stored.tags(), value.tags(), "{yaml}");
    }
}
