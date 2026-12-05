//! Checks that this crate's Cargo features work on their own.

/// `rkyv_format` makes `Cacheable` require rkyv traits, so it must also turn on rkyv
/// support for the HTTP response type that gets cached. Without that, `hitbox-tower`
/// does not compile for a project that enables only this crate's feature.
#[cfg(feature = "rkyv_format")]
#[test]
fn rkyv_format_keeps_http_responses_cacheable() {
    fn assert_cacheable<T: hitbox::Cacheable>() {}

    assert_cacheable::<hitbox_http::SerializableHttpResponse>();
}
