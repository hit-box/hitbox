//! The layout of a [`CacheKey`] in the Bitcode format.
//!
//! The encoding is derived for plain structs, so it uses only the public
//! API of bitcode. The order and the types of the fields are the stored layout: a change needs a
//! new [`WIRE_VERSION`](super::WIRE_VERSION).
//!
//! Backends find a key by its bytes, so one key must always give the same bytes: the short forms,
//! [`GroupsLayout::OnePartEach`] and no [`ExtraLayout`], are used whenever they apply.

use bitcode::{Decode, Encode};
use hitbox_core::{CacheKey, KeyKind, KeyPart, KeyScope};

use super::{split_groups, unknown};
use crate::format::FormatError;

#[derive(Encode, Decode)]
pub(super) struct KeyLayout<'a> {
    parts: Vec<PartLayout<'a>>,
    groups: GroupsLayout,
    scope: ScopeLayout<'a>,
    /// `None` when all of these fields have their default values.
    extra: Option<ExtraLayout<'a>>,
}

#[derive(Encode, Decode)]
enum GroupsLayout {
    /// One part in each group: every extractor added one part.
    OnePartEach,
    /// The number of parts in each group; the lengths sum to the number of parts.
    Lengths(Vec<u32>),
}

/// The fields that most keys leave at their default values.
#[derive(Encode, Decode, Default, PartialEq)]
struct ExtraLayout<'a> {
    version: u32,
    prefix: &'a str,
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

#[derive(Encode, Decode, Default, PartialEq)]
enum KindLayout {
    #[default]
    Data,
    Tag,
}

impl<'a> TryFrom<&'a CacheKey> for KeyLayout<'a> {
    type Error = FormatError;

    fn try_from(key: &'a CacheKey) -> Result<Self, Self::Error> {
        let groups = if key.groups().all(|group| group.len() == 1) {
            GroupsLayout::OnePartEach
        } else {
            let lengths = key
                .groups()
                .map(|group| u32::try_from(group.len()))
                .collect::<Result<_, _>>()
                .map_err(|_| unknown("a group has too many parts"))?;
            GroupsLayout::Lengths(lengths)
        };
        let extra = ExtraLayout {
            version: key.version(),
            prefix: key.prefix(),
            scope_version: key.scope_version(),
            kind: match key.kind() {
                KeyKind::Data => KindLayout::Data,
                KeyKind::Tag => KindLayout::Tag,
                _ => return Err(unknown("the kind is unknown to this format")),
            },
        };
        Ok(KeyLayout {
            parts: key
                .parts()
                .map(|part| PartLayout {
                    name: part.key(),
                    value: part.value().map(<[u8]>::to_vec),
                })
                .collect(),
            groups,
            scope: match key.scope() {
                KeyScope::None => ScopeLayout::None,
                KeyScope::Position(index) => ScopeLayout::Position(*index),
                KeyScope::Name(name) => ScopeLayout::Name(name),
                _ => return Err(unknown("the scope is unknown to this format")),
            },
            extra: (extra != ExtraLayout::default()).then_some(extra),
        })
    }
}

impl TryFrom<KeyLayout<'_>> for CacheKey {
    type Error = FormatError;

    fn try_from(layout: KeyLayout<'_>) -> Result<Self, Self::Error> {
        let parts: Vec<_> = layout
            .parts
            .into_iter()
            .map(|part| KeyPart::new(part.name, part.value))
            .collect();
        let lengths = match layout.groups {
            GroupsLayout::OnePartEach => vec![1; parts.len()],
            GroupsLayout::Lengths(lengths) => lengths,
        };
        let groups = split_groups(parts, &lengths)?;
        let scope = match layout.scope {
            ScopeLayout::None => KeyScope::None,
            ScopeLayout::Position(index) => KeyScope::Position(index),
            ScopeLayout::Name(name) => KeyScope::name(name),
        };
        let extra = layout.extra.unwrap_or_default();
        let kind = match extra.kind {
            KindLayout::Data => KeyKind::Data,
            KindLayout::Tag => KeyKind::Tag,
        };
        Ok(CacheKey::from_groups(extra.prefix, extra.version, groups)
            .scoped(scope, extra.scope_version)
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
                groups: GroupsLayout::Lengths(groups),
                scope: ScopeLayout::None,
                extra: None,
            });
            CacheKey::try_from(bitcode::decode::<KeyLayout<'_>>(&bytes).unwrap())
        };
        assert_eq!(decode(vec![1]).unwrap(), CacheKey::from_str("k", "v"));
        for groups in [vec![0], vec![2, 3], vec![u32::MAX, 2], vec![]] {
            assert!(decode(groups.clone()).is_err(), "groups {groups:?}");
        }
    }
}
