//! Property tests: distinct key inputs stay distinct through key construction
//! and both stored formats.

use hitbox_backend::CacheKeyFormat;
use hitbox_core::{CacheKey, KeyKind, KeyPart, KeyScope};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::select;

/// A key part as plain data: a name and a value that may be absent.
type Part = (String, Option<Vec<u8>>);

/// Everything a key is built from.
#[derive(Clone, Debug, PartialEq)]
struct Input {
    prefix: String,
    version: u32,
    scope: KeyScope,
    scope_version: u32,
    kind: KeyKind,
    groups: Vec<Vec<Part>>,
}

impl Input {
    fn key(&self) -> CacheKey {
        let groups = self.groups.iter().map(|group| {
            group
                .iter()
                .map(|(name, value)| KeyPart::new(name, value.as_deref()))
                .collect()
        });
        CacheKey::from_groups(self.prefix.as_str(), self.version, groups)
            .scoped(self.scope.clone(), self.scope_version)
            .with_kind(self.kind)
    }

    /// A data key without a scope, from groups only.
    fn plain(groups: Vec<Vec<Part>>) -> Self {
        Input {
            prefix: String::new(),
            version: 0,
            scope: KeyScope::None,
            scope_version: 0,
            kind: KeyKind::Data,
            groups,
        }
    }
}

/// Small alphabets, so that random inputs often differ in one detail only:
/// a repeated value, the order, an absent versus an empty value, a byte that
/// is not UTF-8, the delimiters of the text format, a group boundary, an empty
/// name, a scope name that reads like a position, or the kind.
fn part() -> impl Strategy<Value = Part> {
    let name = select(vec![
        "", "a", "b", "a&b", "a=", "a:", "_h", "+", " ", "%", "é",
    ])
    .prop_map(str::to_owned);
    let byte = select(vec![
        b'a', b'b', b'&', b'=', b'%', b'+', b' ', b':', b'/', 0x00, 0xC3, 0xFF,
    ]);
    (name, option::of(vec(byte, 0..3)))
}

fn input() -> impl Strategy<Value = Input> {
    let prefix =
        select(vec!["", "0", "1", "users", "a&b=c", "a:0", ":", "+ "]).prop_map(str::to_owned);
    let scope = select(vec![
        KeyScope::None,
        KeyScope::Position(0),
        KeyScope::Position(1),
        KeyScope::name(""),
        KeyScope::name("1"),
        KeyScope::name("pos.1"),
        KeyScope::name("1:0"),
        KeyScope::name(":"),
        KeyScope::name("users"),
    ]);
    let kind = select(vec![KeyKind::Data, KeyKind::Tag]);
    (
        (prefix, 0u32..3),
        (scope, 0u32..3, kind),
        vec(vec(part(), 0..3), 0..7),
    )
        .prop_map(
            |((prefix, version), (scope, scope_version, kind), groups)| Input {
                prefix,
                version,
                scope,
                scope_version,
                kind,
                groups,
            },
        )
}

const FORMATS: [CacheKeyFormat; 2] = [CacheKeyFormat::Bitcode, CacheKeyFormat::UrlEncoded];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn both_formats_round_trip_every_key(input in input()) {
        let key = input.key();
        for format in FORMATS {
            let bytes = format.serialize(&key).unwrap();
            let decoded = format.deserialize(&bytes).unwrap();
            prop_assert_eq!(&decoded, &key, "{:?}", format);
            prop_assert!(decoded.groups().eq(key.groups()), "{:?}", format);
        }
    }

    #[test]
    fn distinct_inputs_give_distinct_keys_and_bytes(first in input(), second in input()) {
        let (first_key, second_key) = (first.key(), second.key());
        prop_assert_eq!(first == second, first_key == second_key);
        for format in FORMATS {
            let first_bytes = format.serialize(&first_key).unwrap();
            let second_bytes = format.serialize(&second_key).unwrap();
            prop_assert_eq!(first == second, first_bytes == second_bytes, "{:?}", format);
        }
    }

    /// Moving one part across a group boundary changes the key.
    #[test]
    fn moving_a_part_across_a_boundary_changes_the_key(
        left in vec(part(), 1..3),
        right in vec(part(), 0..3),
    ) {
        let mut moved_left = left.clone();
        let mut moved_right = right.clone();
        moved_right.insert(0, moved_left.pop().unwrap());
        let before = Input::plain(vec![left, right]);
        let after = Input::plain(vec![moved_left, moved_right]);
        prop_assert_ne!(before.key(), after.key());
        for format in FORMATS {
            prop_assert_ne!(
                format.serialize(&before.key()).unwrap(),
                format.serialize(&after.key()).unwrap()
            );
        }
    }
}
