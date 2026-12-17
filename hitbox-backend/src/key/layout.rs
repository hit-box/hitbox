//! The layout of a [`CacheKey`] in the Bitcode format.
//!
//! The encoding is derived for plain structs, so it uses only the public
//! API of bitcode. The order and the types of the fields are the stored layout: a change needs a
//! new [`WIRE_VERSION`](super::WIRE_VERSION).

use bitcode::{Decode, Encode};
use hitbox_core::{CacheKey, KeyKind, KeyPart, KeyScope};

use super::{malformed, unknown};
use crate::format::FormatError;

#[derive(Encode, Decode)]
pub(super) struct KeyLayout<'a> {
    parts: Vec<PartLayout<'a>>,
    /// The number of parts in each group; the lengths sum to `parts.len()`.
    groups: Vec<u32>,
    version: u32,
    prefix: &'a str,
    scope: ScopeLayout<'a>,
    scope_version: u32,
    kind: KindLayout,
}

#[derive(Encode, Decode)]
struct PartLayout<'a> {
    name: &'a str,
    /// Owned, because bitcode has no encoding for `&[u8]`.
    value: Option<Vec<u8>>,
}

#[derive(Encode, Decode)]
enum ScopeLayout<'a> {
    None,
    Position(u32),
    Name(&'a str),
}

#[derive(Encode, Decode)]
enum KindLayout {
    Data,
    Tag,
}

impl<'a> TryFrom<&'a CacheKey> for KeyLayout<'a> {
    type Error = FormatError;

    fn try_from(key: &'a CacheKey) -> Result<Self, Self::Error> {
        let groups = key
            .groups()
            .map(|group| u32::try_from(group.len()))
            .collect::<Result<_, _>>()
            .map_err(|_| unknown("a group has too many parts"))?;
        Ok(KeyLayout {
            parts: key
                .parts()
                .map(|part| PartLayout {
                    name: part.key(),
                    value: part.value().map(<[u8]>::to_vec),
                })
                .collect(),
            groups,
            version: key.version(),
            prefix: key.prefix(),
            scope: match key.scope() {
                KeyScope::None => ScopeLayout::None,
                KeyScope::Position(index) => ScopeLayout::Position(*index),
                KeyScope::Name(name) => ScopeLayout::Name(name),
                _ => return Err(unknown("the scope is unknown to this format")),
            },
            scope_version: key.scope_version(),
            kind: match key.kind() {
                KeyKind::Data => KindLayout::Data,
                KeyKind::Tag => KindLayout::Tag,
                _ => return Err(unknown("the kind is unknown to this format")),
            },
        })
    }
}

impl TryFrom<KeyLayout<'_>> for CacheKey {
    type Error = FormatError;

    fn try_from(layout: KeyLayout<'_>) -> Result<Self, Self::Error> {
        let total = layout
            .groups
            .iter()
            .try_fold(0usize, |sum, &len| sum.checked_add(len as usize));
        if total != Some(layout.parts.len()) {
            return Err(malformed("the group lengths do not add up to the parts"));
        }
        let mut parts = layout
            .parts
            .into_iter()
            .map(|part| KeyPart::new(part.name, part.value));
        let groups = layout
            .groups
            .iter()
            .map(|&len| parts.by_ref().take(len as usize).collect());
        let scope = match layout.scope {
            ScopeLayout::None => KeyScope::None,
            ScopeLayout::Position(index) => KeyScope::Position(index),
            ScopeLayout::Name(name) => KeyScope::name(name),
        };
        let kind = match layout.kind {
            KindLayout::Data => KeyKind::Data,
            KindLayout::Tag => KeyKind::Tag,
        };
        Ok(CacheKey::from_groups(layout.prefix, layout.version, groups)
            .scoped(scope, layout.scope_version)
            .with_kind(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_lengths_that_do_not_add_up_are_rejected() {
        let decode = |groups: Vec<u32>| {
            let bytes = bitcode::encode(&KeyLayout {
                parts: vec![PartLayout {
                    name: "k",
                    value: Some(b"v".to_vec()),
                }],
                groups,
                version: 0,
                prefix: "",
                scope: ScopeLayout::None,
                scope_version: 0,
                kind: KindLayout::Data,
            });
            CacheKey::try_from(bitcode::decode::<KeyLayout<'_>>(&bytes).unwrap())
        };
        assert_eq!(decode(vec![1]).unwrap(), CacheKey::from_str("k", "v"));
        for groups in [vec![0], vec![2, 3], vec![u32::MAX, 2], vec![]] {
            assert!(decode(groups.clone()).is_err(), "groups {groups:?}");
        }
    }
}
