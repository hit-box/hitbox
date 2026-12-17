//! Cache key serialization formats.
//!
//! This module provides different strategies for serializing [`CacheKey`] to bytes
//! for storage in backends.
//!
//! # Available Formats
//!
//! | Format | Size | Reversible | Use Case |
//! |--------|------|------------|----------|
//! | [`Bitcode`](CacheKeyFormat::Bitcode) | Compact | Yes | Default, most backends |
//! | [`UrlEncoded`](CacheKeyFormat::UrlEncoded) | Larger | Yes | Debugging, human-readable keys |
//!
//! Both formats keep everything that makes two keys different: the kind, the config scope and its
//! version, the prefix, the version, the group lengths, a part without a value apart from an empty
//! one, and values that are not UTF-8.
//!
//! Both formats start every key with [`WIRE_VERSION`], so entries written by a hitbox version with
//! a different storage layout are never read: they miss and stay in the store until they expire.
//! Keys written by hitbox 0.2 carry no version, and in rare cases one has the same bytes as a key
//! of this version: flush the store when upgrading from 0.2.

use std::cell::RefCell;

use bitcode::Buffer;
use hitbox_core::{CacheKey, KeyPart};
use thiserror::Error;

use crate::format::FormatError;

mod layout;
mod url;

use layout::KeyLayout;

/// The version of everything hitbox stores: key and value encodings, tag timestamps, the
/// composition envelope and the layouts of protocol crates such as hitbox-http.
///
/// Every encoded key starts with it, so two hitbox versions that store data differently never
/// read each other's entries. Keys written by hitbox 0.2 predate it and carry no version, so the
/// store must be flushed when upgrading from 0.2. It is raised only in breaking releases, when a
/// stored layout changes; golden-bytes tests under `tests/golden/v{WIRE_VERSION}/` fail when one
/// does.
pub const WIRE_VERSION: u8 = 1;

thread_local! {
    /// Reused between keys: a new bitcode encoder takes more than ten allocations.
    static BUFFER: RefCell<Buffer> = RefCell::new(Buffer::new());
}

/// The largest key, by its size in memory, that uses [`BUFFER`]. A buffer never shrinks, and keys
/// can hold client input of any size.
const MAX_BUFFERED_KEY: usize = 16 * 1024;

/// A key written by a hitbox version with another storage layout.
#[derive(Debug, Error)]
#[error("cache key has wire version {0}, expected {WIRE_VERSION}")]
pub struct WireVersionMismatch(String);

/// A key that does not decode: a header without its fields, a name that is not UTF-8, an unknown
/// kind or scope, or group lengths that do not add up to the number of parts.
#[derive(Debug, Error)]
#[error("cache key is malformed: {0}")]
pub struct MalformedKey(&'static str);

/// Cache key serialization format.
///
/// Determines how [`CacheKey`] is converted to bytes for storage.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheKeyFormat {
    /// Compact binary format using bitcode, after one [`WIRE_VERSION`] byte.
    ///
    /// Produces the smallest keys. This is the default and recommended format.
    #[default]
    Bitcode,

    /// URL-encoded query string format.
    ///
    /// Produces human-readable keys like `_h=1:data:name.users:0::0:1.1&path=/users/42&flag`.
    ///
    /// The header `_h` holds the wire version, the kind (`data` or `tag`), the config scope (empty,
    /// `pos.` and a position, or `name.` and a name), the scope version, the prefix, the version and
    /// the number of parts in each group. Every later pair is a key part; a part without a value has
    /// no `=`. A space is `+`, and other bytes outside letters, digits and `-._~/:,@` are
    /// percent-encoded.
    UrlEncoded,
}

impl CacheKeyFormat {
    /// Serialize a cache key to bytes.
    pub fn serialize(&self, key: &CacheKey) -> Result<Vec<u8>, FormatError> {
        match self {
            CacheKeyFormat::Bitcode => {
                let layout = KeyLayout::try_from(key)?;
                let versioned = |encoded: &[u8]| {
                    let mut bytes = Vec::with_capacity(1 + encoded.len());
                    bytes.push(WIRE_VERSION);
                    bytes.extend_from_slice(encoded);
                    bytes
                };
                Ok(if key.memory_size() > MAX_BUFFERED_KEY {
                    versioned(&bitcode::encode(&layout))
                } else {
                    BUFFER.with_borrow_mut(|buffer| versioned(buffer.encode(&layout)))
                })
            }
            CacheKeyFormat::UrlEncoded => url::serialize(key),
        }
    }

    /// Deserialize bytes back to a cache key.
    ///
    /// Fails if the key was written with another [`WIRE_VERSION`], or if its group lengths do not
    /// add up to its parts.
    pub fn deserialize(&self, data: &[u8]) -> Result<CacheKey, FormatError> {
        match self {
            CacheKeyFormat::Bitcode => match data.split_first() {
                Some((&WIRE_VERSION, rest)) => {
                    let layout: KeyLayout<'_> = bitcode::decode(rest)
                        .map_err(|err| FormatError::Deserialize(Box::new(err)))?;
                    layout.try_into()
                }
                Some((version, _)) => Err(wire_mismatch(&version.to_string())),
                None => Err(wire_mismatch("none")),
            },
            CacheKeyFormat::UrlEncoded => url::deserialize(data),
        }
    }
}

/// Splits the parts of a decoded key into groups; the lengths must add up to the parts.
fn split_groups(parts: Vec<KeyPart>, lengths: &[u32]) -> Result<Vec<Vec<KeyPart>>, FormatError> {
    let total = lengths
        .iter()
        .try_fold(0usize, |sum, &len| sum.checked_add(len as usize));
    if total != Some(parts.len()) {
        return Err(malformed("the group lengths do not add up to the parts"));
    }
    let mut parts = parts.into_iter();
    Ok(lengths
        .iter()
        .map(|&len| parts.by_ref().take(len as usize).collect())
        .collect())
}

/// A kind or a scope that this version of the format does not know.
fn unknown(reason: &'static str) -> FormatError {
    FormatError::Serialize(Box::new(MalformedKey(reason)))
}

fn malformed(reason: &'static str) -> FormatError {
    FormatError::Deserialize(Box::new(MalformedKey(reason)))
}

fn wire_mismatch(found: &str) -> FormatError {
    FormatError::Deserialize(Box::new(WireVersionMismatch(found.to_owned())))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::golden::assert_golden;
    use hitbox_core::{CacheTag, KeyKind, KeyScope};

    fn key() -> CacheKey {
        CacheKey::new(
            "api",
            3,
            vec![
                KeyPart::new("user", Some("42")),
                KeyPart::new("flag", None::<&str>),
            ],
        )
    }

    /// A key that uses every field of the layout.
    fn full_key() -> CacheKey {
        CacheKey::from_groups(
            "tenant",
            3,
            [
                vec![KeyPart::new("method", Some("GET"))],
                vec![],
                vec![
                    KeyPart::new("q", Some(&b"\xff\x00"[..])),
                    KeyPart::new("flag", None::<&str>),
                ],
            ],
        )
        .scoped(KeyScope::name("users"), 4)
        .with_kind(KeyKind::Tag)
    }

    /// The key that a config gives for two extractors with one part each.
    fn common_key() -> CacheKey {
        CacheKey::from_groups(
            "",
            0,
            [
                vec![KeyPart::new("method", Some("GET"))],
                vec![KeyPart::new("id", Some("42"))],
            ],
        )
        .scoped(KeyScope::Position(0), 0)
    }

    #[test]
    fn bitcode_layout_is_stable() {
        let bytes = CacheKeyFormat::Bitcode.serialize(&common_key()).unwrap();
        assert_eq!(bytes.len(), 26);
        assert_golden("key_bitcode_common.bin", &bytes);
        let bytes = CacheKeyFormat::Bitcode.serialize(&key()).unwrap();
        assert_eq!(bytes[0], WIRE_VERSION);
        assert_golden("key_bitcode.bin", &bytes);
        let bytes = CacheKeyFormat::Bitcode.serialize(&full_key()).unwrap();
        assert_golden("key_bitcode_full.bin", &bytes);
    }

    #[test]
    fn url_encoded_layout_is_stable() {
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&key()).unwrap();
        assert_eq!(bytes, b"_h=1:data::0:api:3:2&user=42&flag");
        assert_golden("key_url_encoded.txt", &bytes);
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&full_key()).unwrap();
        assert_eq!(
            bytes,
            b"_h=1:tag:name.users:4:tenant:3:1.0.2&method=GET&q=%FF%00&flag"
        );
        assert_golden("key_url_encoded_full.txt", &bytes);
    }

    #[test]
    fn keys_of_another_wire_version_are_rejected() {
        let mut bitcode = CacheKeyFormat::Bitcode.serialize(&key()).unwrap();
        bitcode[0] = WIRE_VERSION + 1;
        assert!(CacheKeyFormat::Bitcode.deserialize(&bitcode).is_err());
        assert!(CacheKeyFormat::Bitcode.deserialize(&[]).is_err());

        for (url, found) in [
            // Another version can have another header
            ("_h=2:data:api&user=42", "2"),
            // Only the first pair is the header
            ("_h=2:data::0:api:3:1&_h=1:data::0:api:3:1", "2"),
            ("user=42&_h=1:data::0:api:3:1", "none"),
            ("_prefix=api&_version=3&user=42", "none"),
            ("", "none"),
        ] {
            let err = CacheKeyFormat::UrlEncoded
                .deserialize(url.as_bytes())
                .unwrap_err();
            assert!(
                err.to_string().contains(&format!("wire version {found},")),
                "{url}: {err}"
            );
        }
    }

    #[test]
    fn url_encoded_header_is_read_by_position() {
        let key = CacheKey::new(
            "api",
            3,
            vec![
                KeyPart::new("_h", Some("2:tag::0::0:1")),
                KeyPart::new("flag", None::<&str>),
            ],
        );
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&key).unwrap();
        assert_eq!(CacheKeyFormat::UrlEncoded.deserialize(&bytes).unwrap(), key);
    }

    /// Text stays readable, and what looks alike stays different.
    #[test]
    fn url_encoded_text_is_readable_and_exact() {
        for (value, encoded) in [
            ("/api/users/42", "/api/users/42"),
            ("a@b.c, 12:30", "a@b.c,+12:30"),
            (" ", "+"),
            ("+", "%2B"),
            ("%20", "%2520"),
            ("a=b&c", "a%3Db%26c"),
            ("\"US\"", "%22US%22"),
            ("é", "%C3%A9"),
        ] {
            let key = CacheKey::new("", 0, vec![KeyPart::new("q", Some(value))]);
            let bytes = CacheKeyFormat::UrlEncoded.serialize(&key).unwrap();
            assert_eq!(
                String::from_utf8(bytes.clone()).unwrap(),
                format!("_h=1:data::0::0:1&q={encoded}")
            );
            assert_eq!(CacheKeyFormat::UrlEncoded.deserialize(&bytes).unwrap(), key);
        }
    }

    /// The header splits at `:`, so free text in it escapes that byte.
    #[test]
    fn url_encoded_header_escapes_its_delimiter() {
        let key = CacheKey::new("a:b", 0, vec![]).scoped(KeyScope::name("pos.1:x y"), 0);
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&key).unwrap();
        assert_eq!(bytes, b"_h=1:data:name.pos.1%3Ax+y:0:a%3Ab:0:0");
        assert_eq!(CacheKeyFormat::UrlEncoded.deserialize(&bytes).unwrap(), key);
    }

    /// A key with what both formats must keep apart: groups (an empty one included), a part
    /// without a value, an empty value, bytes that are not UTF-8 and the URL delimiters.
    fn grouped_key() -> CacheKey {
        CacheKey::from_groups(
            "users",
            2,
            [
                vec![KeyPart::new("method", Some("GET"))],
                vec![],
                vec![
                    KeyPart::new("q", Some(&b"a&b=c+d%e \xff"[..])),
                    KeyPart::new("flag", None::<&str>),
                    KeyPart::new("empty", Some("")),
                    KeyPart::new("na&me=", Some("v")),
                ],
            ],
        )
        .scoped(KeyScope::name("a.b&c"), 5)
    }

    #[test]
    fn both_formats_round_trip_groups_bytes_and_flags() {
        let key = grouped_key();
        for format in [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded] {
            let bytes = format.serialize(&key).unwrap();
            assert_eq!(format.deserialize(&bytes).unwrap(), key, "{format:?}");
        }
        let url = String::from_utf8(CacheKeyFormat::UrlEncoded.serialize(&key).unwrap()).unwrap();
        assert_eq!(
            url,
            "_h=1:data:name.a.b%26c:5:users:2:1.0.4\
             &method=GET&q=a%26b%3Dc%2Bd%25e+%FF&flag&empty=&na%26me%3D=v"
        );
    }

    #[test]
    fn both_formats_keep_keys_apart() {
        let flat = CacheKey::from_groups(
            "",
            0,
            [
                vec![
                    KeyPart::new("x", Some("json")),
                    KeyPart::new("x", Some("xml")),
                ],
                vec![],
            ],
        );
        let split = CacheKey::from_groups(
            "",
            0,
            [
                vec![KeyPart::new("x", Some("json"))],
                vec![KeyPart::new("x", Some("xml"))],
            ],
        );
        let none = CacheKey::new("", 0, vec![KeyPart::new("flag", None::<&str>)]);
        let empty = CacheKey::new("", 0, vec![KeyPart::new("flag", Some(""))]);
        for format in [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded] {
            let encode = |key: &CacheKey| format.serialize(key).unwrap();
            assert_ne!(encode(&flat), encode(&split), "{format:?}");
            assert_ne!(encode(&none), encode(&empty), "{format:?}");
            assert_ne!(
                encode(&flat.clone().scoped(KeyScope::name("a"), 0)),
                encode(&flat.clone().scoped(KeyScope::name("b"), 0)),
                "{format:?}"
            );
        }
    }

    /// The collisions of the #349 review: a position and a name, a tenant in the prefix under one
    /// config scope, a scope version, and a data key with the parts of a tag key.
    #[test]
    fn both_formats_keep_scopes_tenants_and_kinds_apart() {
        let id = || CacheKey::new("", 0, vec![KeyPart::new("id", Some("1"))]);
        let tenant = |prefix| {
            CacheKey::new(prefix, 2, vec![KeyPart::new("id", Some("1"))])
                .scoped(KeyScope::name("users"), 0)
        };
        let tag = CacheTag::new("product").to_cache_key("__hitbox_tag");
        let data_like_tag = CacheKey::new(
            "__hitbox_tag",
            0,
            vec![KeyPart::new("tag", Some("product"))],
        );
        let pairs = [
            (
                id().scoped(KeyScope::Position(1), 0),
                id().scoped(KeyScope::name("1"), 0),
            ),
            (id(), id().scoped(KeyScope::None, 1)),
            (tenant("aa"), tenant("bb")),
            (tag, data_like_tag),
        ];
        for format in [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded] {
            for (first, second) in &pairs {
                let (first_bytes, second_bytes) = (
                    format.serialize(first).unwrap(),
                    format.serialize(second).unwrap(),
                );
                assert_ne!(
                    first_bytes, second_bytes,
                    "{format:?}: {first} and {second}"
                );
                assert_eq!(&format.deserialize(&first_bytes).unwrap(), first);
                assert_eq!(&format.deserialize(&second_bytes).unwrap(), second);
            }
        }
    }

    /// The short forms of the Bitcode layout: each default field and each group shape on its own.
    #[test]
    fn both_formats_round_trip_default_and_set_fields() {
        let part = || KeyPart::new("id", Some("1"));
        let shapes = [
            vec![],
            vec![vec![]],
            vec![vec![part()]],
            vec![vec![part()], vec![part()]],
            vec![vec![part(), part()]],
            vec![vec![part(), part()], vec![]],
            vec![vec![], vec![part(), part()]],
        ];
        let mut keys = Vec::new();
        for groups in shapes {
            for (prefix, version, scope_version) in
                [("", 0, 0), ("a", 0, 0), ("", 1, 0), ("", 0, 1)]
            {
                for kind in [KeyKind::Data, KeyKind::Tag] {
                    keys.push(
                        CacheKey::from_groups(prefix, version, groups.clone())
                            .scoped(KeyScope::None, scope_version)
                            .with_kind(kind),
                    );
                }
            }
        }
        for format in [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded] {
            let mut seen = HashSet::new();
            for key in &keys {
                let bytes = format.serialize(key).unwrap();
                assert_eq!(&format.deserialize(&bytes).unwrap(), key, "{format:?}");
                assert!(seen.insert(bytes), "{format:?}: {key} is not unique");
            }
        }
    }

    /// The buffer is shared by the keys of a thread, so no key may leave anything behind in it. A
    /// key that is too large for the buffer is written in the same way.
    #[test]
    fn a_reused_buffer_does_not_change_key_bytes() {
        let large = CacheKey::from_str("body", &"x".repeat(MAX_BUFFERED_KEY));
        assert!(large.memory_size() > MAX_BUFFERED_KEY);
        let keys = [common_key(), full_key(), large, key(), grouped_key()];
        for key in keys.iter().chain(keys.iter().rev()) {
            let bytes = CacheKeyFormat::Bitcode.serialize(key).unwrap();
            let fresh = bitcode::encode(&KeyLayout::try_from(key).unwrap());
            assert_eq!(bytes[1..], fresh);
        }
    }

    /// A part with an empty name and no value is written as an empty pair, at any place.
    #[test]
    fn url_encoded_keeps_a_part_with_an_empty_name() {
        let empty = || KeyPart::new("", None::<&str>);
        let other = || KeyPart::new("a", Some("1"));
        for parts in [
            vec![empty()],
            vec![empty(), other()],
            vec![other(), empty(), other()],
            vec![other(), empty()],
            vec![empty(), empty()],
        ] {
            let key = CacheKey::from_groups("", 0, [parts, vec![]]);
            for format in [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded] {
                let bytes = format.serialize(&key).unwrap();
                assert_eq!(
                    format.deserialize(&bytes).unwrap(),
                    key,
                    "{format:?}: {key}"
                );
            }
        }
    }

    #[test]
    fn url_encoded_rejects_a_malformed_key() {
        assert!(
            CacheKeyFormat::UrlEncoded
                .deserialize(b"_h=1:data::0::0:1&a=1")
                .is_ok()
        );
        for input in [
            // Group lengths that do not add up, are not numbers, or overflow
            "_h=1:data::0::0:2&a=1",
            "_h=1:data::0::0:&a=1",
            "_h=1:data::0::0:1",
            "_h=1:data::0::0:x&a=1",
            "_h=1:data::0::0:1.&a=1",
            "_h=1:data::0::0:4294967295.2&a=1",
            "_h=1:data::0::0:4294967296&a=1",
            // A header with a field less or more
            "_h=1:data::0::1&a=1",
            "_h=1:data::0::0:1:&a=1",
            // A kind or a scope that the format does not know, or a version that is no number
            "_h=1:lock::0::0:1&a=1",
            "_h=1:data:users:0::0:1&a=1",
            "_h=1:data:pos.x:0::0:1&a=1",
            "_h=1:data::x::0:1&a=1",
            "_h=1:data::0::x:1&a=1",
            // Text that is not UTF-8 in a name, a scope or a prefix
            "_h=1:data::0::0:1&%FF=1",
            "_h=1:data:name.%FF:0::0:1&a=1",
            "_h=1:data::0:%FF:0:1&a=1",
        ] {
            let err = CacheKeyFormat::UrlEncoded
                .deserialize(input.as_bytes())
                .unwrap_err();
            assert!(err.to_string().contains("malformed"), "{input}: {err}");
        }
    }
}
