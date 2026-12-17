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

use std::str::from_utf8;

use hitbox_core::{CacheKey, KeyKind, KeyPart, KeyScope};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use thiserror::Error;

use crate::format::FormatError;

mod layout;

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

const WIRE_KEY: &str = "_wire";
const KIND_KEY: &str = "_kind";
const SCOPE_KEY: &str = "_scope";
const SCOPE_VERSION_KEY: &str = "_scope_version";
const PREFIX_KEY: &str = "_prefix";
const VERSION_KEY: &str = "_version";
const GROUPS_KEY: &str = "_groups";

/// Bytes that a URL-encoded key writes as they are: letters, digits and the unreserved marks of
/// RFC 3986. Everything else, `&`, `=`, `+` and `%` included, is percent-encoded, so a pair splits
/// at its first `=` and pairs at `&` without ambiguity.
const KEY_TEXT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A key written by a hitbox version with another storage layout.
#[derive(Debug, Error)]
#[error("cache key has wire version {0}, expected {WIRE_VERSION}")]
pub struct WireVersionMismatch(String);

/// A URL-encoded key without one of its leading metadata fields.
#[derive(Debug, Error)]
#[error("cache key has no `{0}` field in its place")]
pub struct MissingKeyField(&'static str);

/// A URL-encoded key that does not decode: a name that is not UTF-8, an unknown kind or scope, or
/// group lengths that are not numbers or do not add up to the number of parts.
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
    /// Produces human-readable keys like
    /// `_wire=1&_kind=data&_scope=name.users&_scope_version=0&_prefix=&_version=0&_groups=1.1&user=123&flag`.
    /// `_kind` is `data` or `tag`; `_scope` is empty without a config scope, `pos.` and a position, or
    /// `name.` and a name; `_groups` holds the number of parts of each group, a part without a value
    /// has no `=`, and names and values are percent-encoded bytes. Useful for debugging and
    /// human-readable storage keys.
    UrlEncoded,
}

impl CacheKeyFormat {
    /// Serialize a cache key to bytes.
    pub fn serialize(&self, key: &CacheKey) -> Result<Vec<u8>, FormatError> {
        match self {
            CacheKeyFormat::Bitcode => {
                let encoded = bitcode::encode(&KeyLayout::try_from(key)?);
                let mut bytes = Vec::with_capacity(1 + encoded.len());
                bytes.push(WIRE_VERSION);
                bytes.extend_from_slice(&encoded);
                Ok(bytes)
            }
            CacheKeyFormat::UrlEncoded => {
                let groups = key
                    .groups()
                    .map(|group| group.len().to_string())
                    .collect::<Vec<_>>()
                    .join(".");
                let mut out = String::new();
                push_pair(
                    &mut out,
                    WIRE_KEY.as_bytes(),
                    Some(WIRE_VERSION.to_string().as_bytes()),
                );
                let kind = match key.kind() {
                    KeyKind::Data => "data",
                    KeyKind::Tag => "tag",
                    _ => return Err(unknown("the kind is unknown to this format")),
                };
                push_pair(&mut out, KIND_KEY.as_bytes(), Some(kind.as_bytes()));
                let scope = match key.scope() {
                    KeyScope::None => String::new(),
                    KeyScope::Position(index) => format!("pos.{index}"),
                    KeyScope::Name(name) => format!("name.{name}"),
                    _ => return Err(unknown("the scope is unknown to this format")),
                };
                push_pair(&mut out, SCOPE_KEY.as_bytes(), Some(scope.as_bytes()));
                push_pair(
                    &mut out,
                    SCOPE_VERSION_KEY.as_bytes(),
                    Some(key.scope_version().to_string().as_bytes()),
                );
                push_pair(
                    &mut out,
                    PREFIX_KEY.as_bytes(),
                    Some(key.prefix().as_bytes()),
                );
                push_pair(
                    &mut out,
                    VERSION_KEY.as_bytes(),
                    Some(key.version().to_string().as_bytes()),
                );
                push_pair(&mut out, GROUPS_KEY.as_bytes(), Some(groups.as_bytes()));
                for part in key.parts() {
                    push_pair(&mut out, part.key().as_bytes(), part.value());
                }
                Ok(out.into_bytes())
            }
        }
    }

    /// Deserialize bytes back to a cache key.
    ///
    /// Fails if the key was written with another [`WIRE_VERSION`], or if its group lengths do not
    /// add up to its parts. A URL-encoded key must start with its `_wire`, `_kind`, `_scope`,
    /// `_scope_version`, `_prefix`, `_version` and `_groups` fields in that order; every later pair
    /// is a key part, whatever its name, an empty one included.
    pub fn deserialize(&self, data: &[u8]) -> Result<CacheKey, FormatError> {
        match self {
            CacheKeyFormat::Bitcode => match data.split_first() {
                Some((&WIRE_VERSION, rest)) => {
                    let layout: KeyLayout<'_> = bitcode::decode(rest)
                        .map_err(|err| FormatError::Deserialize(Box::new(err)))?;
                    layout.try_into()
                }
                other => {
                    let found = other.map_or_else(|| "none".to_owned(), |(v, _)| v.to_string());
                    Err(FormatError::Deserialize(Box::new(WireVersionMismatch(
                        found,
                    ))))
                }
            },
            CacheKeyFormat::UrlEncoded => {
                let input =
                    from_utf8(data).map_err(|err| FormatError::Deserialize(Box::new(err)))?;
                // An empty pair is a part with an empty name and no value
                let mut pairs = input.split('&').map(|pair| match pair.split_once('=') {
                    Some((name, value)) => (decode(name), Some(decode(value))),
                    None => (decode(pair), None),
                });

                // The serializer writes the metadata first, so it is read by position: a later
                // pair named `_wire` or `_prefix` is a key part.
                let wire = next_field(&mut pairs, WIRE_KEY).ok();
                if wire.as_deref() != Some(WIRE_VERSION.to_string().as_str()) {
                    let found = wire.unwrap_or_else(|| "none".to_owned());
                    return Err(FormatError::Deserialize(Box::new(WireVersionMismatch(
                        found,
                    ))));
                }
                let kind = match next_field(&mut pairs, KIND_KEY)?.as_str() {
                    "data" => KeyKind::Data,
                    "tag" => KeyKind::Tag,
                    _ => return Err(malformed("the kind is unknown")),
                };
                let scope = next_field(&mut pairs, SCOPE_KEY)?;
                let scope = match scope.split_once('.') {
                    None if scope.is_empty() => KeyScope::None,
                    Some(("pos", index)) => KeyScope::Position(
                        index
                            .parse()
                            .map_err(|_| malformed("the scope position is not a number"))?,
                    ),
                    Some(("name", name)) => KeyScope::name(name),
                    _ => return Err(malformed("the scope is unknown")),
                };
                let scope_version = next_field(&mut pairs, SCOPE_VERSION_KEY)?
                    .parse()
                    .map_err(|err| FormatError::Deserialize(Box::new(err)))?;
                let prefix = next_field(&mut pairs, PREFIX_KEY)?;
                let version = next_field(&mut pairs, VERSION_KEY)?
                    .parse()
                    .map_err(|err| FormatError::Deserialize(Box::new(err)))?;
                let groups = next_field(&mut pairs, GROUPS_KEY)?;
                let lengths = if groups.is_empty() {
                    Vec::new()
                } else {
                    groups
                        .split('.')
                        .map(str::parse::<usize>)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| malformed("the group lengths are not numbers"))?
                };
                let mut parts = Vec::new();
                for (name, value) in pairs {
                    let name =
                        String::from_utf8(name).map_err(|_| malformed("a name is not UTF-8"))?;
                    parts.push(KeyPart::new(name, value));
                }
                let total = lengths
                    .iter()
                    .try_fold(0usize, |sum, &len| sum.checked_add(len));
                if total != Some(parts.len()) {
                    return Err(malformed("the group lengths do not add up to the parts"));
                }
                let mut parts = parts.into_iter();
                let grouped = lengths
                    .iter()
                    .map(|&len| parts.by_ref().take(len).collect::<Vec<_>>())
                    .collect::<Vec<_>>();
                Ok(CacheKey::from_groups(prefix, version, grouped)
                    .scoped(scope, scope_version)
                    .with_kind(kind))
            }
        }
    }
}

/// Appends `name=value`, or `name` for a part without a value, as percent-encoded bytes.
fn push_pair(out: &mut String, name: &[u8], value: Option<&[u8]>) {
    if !out.is_empty() {
        out.push('&');
    }
    out.extend(percent_encode(name, KEY_TEXT));
    if let Some(value) = value {
        out.push('=');
        out.extend(percent_encode(value, KEY_TEXT));
    }
}

/// The bytes of a percent-encoded name or value.
fn decode(raw: &str) -> Vec<u8> {
    percent_decode_str(raw).collect()
}

/// A kind or a scope that this version of the format does not know.
fn unknown(reason: &'static str) -> FormatError {
    FormatError::Serialize(Box::new(MalformedKey(reason)))
}

fn malformed(reason: &'static str) -> FormatError {
    FormatError::Deserialize(Box::new(MalformedKey(reason)))
}

/// Takes the next pair if it is the metadata field `name`, with a UTF-8 value.
fn next_field(
    pairs: &mut impl Iterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    name: &'static str,
) -> Result<String, FormatError> {
    match pairs.next() {
        Some((key, Some(value))) if key == name.as_bytes() => {
            String::from_utf8(value).map_err(|_| malformed("a metadata field is not UTF-8"))
        }
        _ => Err(FormatError::Deserialize(Box::new(MissingKeyField(name)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden::assert_golden;
    use hitbox_core::CacheTag;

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

    #[test]
    fn bitcode_layout_is_stable() {
        let bytes = CacheKeyFormat::Bitcode.serialize(&key()).unwrap();
        assert_eq!(bytes[0], WIRE_VERSION);
        assert_golden("key_bitcode.bin", &bytes);
        let bytes = CacheKeyFormat::Bitcode.serialize(&full_key()).unwrap();
        assert_golden("key_bitcode_full.bin", &bytes);
    }

    #[test]
    fn url_encoded_layout_is_stable() {
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&key()).unwrap();
        assert_eq!(
            String::from_utf8(bytes.clone()).unwrap(),
            "_wire=1&_kind=data&_scope=&_scope_version=0&_prefix=api&_version=3&_groups=2&user=42&flag"
        );
        assert_golden("key_url_encoded.txt", &bytes);
    }

    #[test]
    fn keys_of_another_wire_version_are_rejected() {
        let mut bitcode = CacheKeyFormat::Bitcode.serialize(&key()).unwrap();
        bitcode[0] = WIRE_VERSION + 1;
        assert!(CacheKeyFormat::Bitcode.deserialize(&bitcode).is_err());
        assert!(CacheKeyFormat::Bitcode.deserialize(&[]).is_err());

        let url = "_wire=2&_kind=data&_scope=&_scope_version=0&_prefix=api&_version=3&user=42";
        let err = CacheKeyFormat::UrlEncoded
            .deserialize(url.as_bytes())
            .err()
            .unwrap();
        assert!(err.to_string().contains("wire version 2"), "{err}");
        let unversioned = "_kind=data&_scope=&_scope_version=0&_prefix=api&_version=3&user=42";
        assert!(
            CacheKeyFormat::UrlEncoded
                .deserialize(unversioned.as_bytes())
                .is_err()
        );
        // Only the leading `_wire` pair is the version; a later one is a key part.
        let duplicate =
            "_wire=2&_kind=data&_scope=&_scope_version=0&_prefix=api&_version=3&_wire=1";
        let err = CacheKeyFormat::UrlEncoded
            .deserialize(duplicate.as_bytes())
            .err()
            .unwrap();
        assert!(err.to_string().contains("wire version 2"), "{err}");
    }

    #[test]
    fn url_encoded_metadata_is_read_by_position() {
        let key = CacheKey::new(
            "api",
            3,
            vec![
                KeyPart::new("_wire", Some("2")),
                KeyPart::new("_kind", Some("tag")),
                KeyPart::new("_scope", Some("pos.1")),
                KeyPart::new("_prefix", Some("other")),
                KeyPart::new("_version", Some("9")),
                KeyPart::new("flag", None::<&str>),
            ],
        );
        let bytes = CacheKeyFormat::UrlEncoded.serialize(&key).unwrap();
        assert_eq!(CacheKeyFormat::UrlEncoded.deserialize(&bytes).unwrap(), key);

        let out_of_order = "_wire=1&_kind=data&_scope=&_scope_version=0&_version=3&_prefix=api";
        let err = CacheKeyFormat::UrlEncoded
            .deserialize(out_of_order.as_bytes())
            .err()
            .unwrap();
        assert!(err.to_string().contains("`_prefix`"), "{err}");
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
            "_wire=1&_kind=data&_scope=name.a.b%26c&_scope_version=5&_prefix=users&_version=2\
             &_groups=1.0.4&method=GET&q=a%26b%3Dc%2Bd%25e%20%FF&flag&empty=&na%26me%3D=v"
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
    fn url_encoded_rejects_group_lengths_that_do_not_add_up() {
        let meta = "_wire=1&_kind=data&_scope=&_scope_version=0&_prefix=&_version=0";
        for input in [
            format!("{meta}&_groups=2&a=1"),
            format!("{meta}&_groups=x&a=1"),
            format!("{meta}&a=1"),
            // Lengths whose sum overflows
            format!("{meta}&_groups={}.2&a=1", usize::MAX),
            // A kind or a scope that the format does not know
            "_wire=1&_kind=lock&_scope=&_scope_version=0&_prefix=&_version=0&_groups=1&a=1"
                .to_owned(),
            "_wire=1&_kind=data&_scope=users&_scope_version=0&_prefix=&_version=0&_groups=1&a=1"
                .to_owned(),
            "_wire=1&_kind=data&_scope=pos.x&_scope_version=0&_prefix=&_version=0&_groups=1&a=1"
                .to_owned(),
        ] {
            assert!(
                CacheKeyFormat::UrlEncoded
                    .deserialize(input.as_bytes())
                    .is_err(),
                "{input}"
            );
        }
    }
}
