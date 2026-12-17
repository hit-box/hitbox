use std::sync::Arc;

use super::value::INLINE;
use super::*;

fn part(name: &str, value: &str) -> KeyPart {
    KeyPart::new(name, Some(value))
}

#[test]
fn groups_keep_the_boundary_between_extractors() {
    // header [json, xml] + query [] against header [json] + query [xml]
    let a = CacheKey::from_groups("", 0, [vec![part("x", "json"), part("x", "xml")], vec![]]);
    let b = CacheKey::from_groups("", 0, [vec![part("x", "json")], vec![part("x", "xml")]]);
    assert_ne!(a, b);
    assert_eq!(a.parts().collect::<Vec<_>>(), b.parts().collect::<Vec<_>>());
    assert_eq!(a.to_string(), "x=json&x=xml|");
    assert_eq!(b.to_string(), "x=json|x=xml");
}

#[test]
fn builder_records_one_group_per_call() {
    let mut parts = KeyParts::new(());
    parts.push(part("method", "GET"));
    parts.extend(Vec::new());
    parts.extend([part("tag", "a"), part("tag", "b")]);
    let (_, key) = parts.into_cache_key();
    let groups: Vec<usize> = key.groups().map(<[KeyPart]>::len).collect();
    assert_eq!(groups, [1, 0, 2]);
    assert_eq!(key.to_string(), "method=GET||tag=a&tag=b");
}

/// Up to four group lengths are stored inline; more go to the heap and
/// count in the memory size.
#[test]
fn group_lengths_past_four_count_as_heap() {
    let groups =
        |n: usize| CacheKey::from_groups("", 0, (0..n).map(|i| vec![part("p", &i.to_string())]));
    let (four, five) = (groups(4), groups(5));
    assert_eq!(four.groups().count(), 4);
    assert_eq!(five.groups().count(), 5);
    let per_part = std::mem::size_of::<KeyPart>();
    assert_eq!(
        five.memory_size() - four.memory_size() - per_part,
        five.inner.groups.capacity() * 4
    );
}

#[test]
fn scoped_sets_the_config_scope_and_keeps_the_request_prefix() {
    let key = CacheKey::from_groups("", 0, [vec![part("id", "5")]]);
    let users = key.clone().scoped(KeyScope::name("users"), 2);
    let orders = key.clone().scoped(KeyScope::name("orders"), 2);
    assert_ne!(users, orders);
    assert_ne!(users, key.clone().scoped(KeyScope::name("users"), 3));
    assert_eq!(users.scope(), &KeyScope::name("users"));
    assert_eq!(users.scope_version(), 2);
    assert_eq!((users.prefix(), users.version()), ("", 0));
    assert_eq!(users.to_string(), "users@v2/id=5");
    assert_eq!(users.groups().count(), 1);

    // A tenant in the prefix of the request stays apart under one scope
    let tenant =
        |prefix| CacheKey::new(prefix, 2, vec![part("id", "1")]).scoped(KeyScope::name("users"), 0);
    assert_ne!(tenant("aa"), tenant("bb"));
    assert_eq!(tenant("aa").to_string(), "users/aa:v2:id=1");
}

#[test]
fn a_name_a_position_and_no_scope_are_different_keys() {
    let key = CacheKey::from_str("id", "1");
    let none = key.clone().scoped(KeyScope::None, 0);
    let position = key.clone().scoped(KeyScope::Position(1), 0);
    let name = key.clone().scoped(KeyScope::name("1"), 0);
    assert_eq!(none, key);
    assert_ne!(position, name);
    assert_ne!(position, none);
    assert_eq!(position.to_string(), "#1/id=1");
    assert_eq!(name.to_string(), "1/id=1");
    // A version without a scope also counts
    assert_ne!(key.clone().scoped(KeyScope::None, 1), key);
    assert_eq!(
        key.clone().scoped(KeyScope::None, 1).to_string(),
        "@v1/id=1"
    );
}

#[test]
fn scoping_an_unshared_key_does_not_allocate_a_new_one() {
    let key = CacheKey::from_str("id", "1");
    let before = Arc::as_ptr(&key.inner);
    let scoped = key.scoped(KeyScope::Position(0), 0);
    assert_eq!(Arc::as_ptr(&scoped.inner), before);

    // A shared key is copied, and the copy keeps its own scope
    let shared = scoped.clone();
    let rescoped = scoped.scoped(KeyScope::name("users"), 0);
    assert_eq!(shared.scope(), &KeyScope::Position(0));
    assert_eq!(rescoped.scope(), &KeyScope::name("users"));
}

#[test]
fn a_long_scope_name_counts_as_heap() {
    let key = CacheKey::from_str("id", "1");
    let name = "a config name longer than 23 bytes";
    let scoped = key.clone().scoped(KeyScope::name(name), 0);
    assert_eq!(scoped.memory_size() - key.memory_size(), name.len() - 23);
    let back = scoped.scoped(KeyScope::None, 0);
    assert_eq!(back.memory_size(), key.memory_size());
}

#[test]
fn a_tag_key_never_equals_a_data_key() {
    let data = CacheKey::new("__hitbox_tag", 0, vec![part("tag", "product")]);
    let tag = data.clone().with_kind(KeyKind::Tag);
    assert_ne!(data, tag);
    assert_eq!(tag.kind(), KeyKind::Tag);
    assert_eq!(tag.to_string(), "[tag] __hitbox_tag:tag=product");
}

#[test]
fn key_value_is_bytes() {
    let short = KeyValue::from("abc");
    let long = KeyValue::from("a value longer than twenty-two bytes");
    assert_eq!(short.as_bytes(), b"abc");
    assert_eq!(long.as_str(), Some("a value longer than twenty-two bytes"));
    assert_eq!(short.heap_size(), 0);
    assert_eq!(long.heap_size(), long.len());
    // Equality and hashing follow the bytes, whatever the storage
    assert_eq!(
        KeyValue::from(vec![1u8; 30]),
        KeyValue::from(&[1u8; 30][..])
    );
    assert_ne!(KeyValue::from(&b"\xff"[..]), KeyValue::from(&b"\xfe"[..]));
    let exactly_inline = KeyValue::from(&[7u8; INLINE][..]);
    assert_eq!(exactly_inline.heap_size(), 0);
    assert_eq!(exactly_inline.len(), INLINE);
}

#[test]
fn none_and_empty_values_differ() {
    assert_ne!(
        KeyPart::new("flag", None::<&str>),
        KeyPart::new("flag", Some(""))
    );
}

#[test]
fn bitcode_round_trip_keeps_groups_bytes_and_scope() {
    let key = |scope| {
        CacheKey::from_groups(
            "users",
            3,
            [
                vec![part("method", "GET")],
                vec![],
                vec![
                    KeyPart::new("q", Some(&b"\xff\x00"[..])),
                    KeyPart::new("flag", None::<&str>),
                ],
                vec![part("long", "a value longer than twenty-two bytes")],
            ],
        )
        .scoped(scope, 4)
    };
    let keys = [
        key(KeyScope::None),
        key(KeyScope::Position(7)),
        key(KeyScope::name("a config name longer than 23 bytes")),
        key(KeyScope::None).with_kind(KeyKind::Tag),
    ];
    for key in &keys {
        let bytes = bitcode::encode(key);
        let decoded: CacheKey = bitcode::decode(&bytes).unwrap();
        assert_eq!(&decoded, key);
        assert_eq!(decoded.memory_size(), key.memory_size());
    }
    // Several keys in one buffer, with a scope value for some of them only
    let bytes = bitcode::encode(&keys.to_vec());
    let decoded: Vec<CacheKey> = bitcode::decode(&bytes).unwrap();
    assert_eq!(decoded, keys);
}

/// The layout of a key as the encoder writes it, with any group lengths.
#[derive(bitcode::Encode)]
struct RawKey {
    parts: Vec<KeyPart>,
    groups: Vec<u32>,
    version: u32,
    prefix: String,
    scope: RawScope,
    scope_version: u32,
    kind: RawKind,
}

#[derive(bitcode::Encode)]
#[allow(dead_code)]
enum RawScope {
    None,
    Position(u32),
    Name(String),
}

#[derive(bitcode::Encode)]
#[allow(dead_code)]
enum RawKind {
    Data,
    Tag,
}

#[test]
fn bitcode_rejects_group_lengths_that_do_not_add_up() {
    let raw = |groups: Vec<u32>| RawKey {
        parts: vec![part("k", "v")],
        groups,
        version: 0,
        prefix: String::new(),
        scope: RawScope::None,
        scope_version: 0,
        kind: RawKind::Data,
    };
    let valid = bitcode::encode(&raw(vec![1]));
    assert_eq!(
        bitcode::decode::<CacheKey>(&valid).unwrap(),
        CacheKey::from_str("k", "v")
    );
    for groups in [vec![0], vec![2, 3], vec![u32::MAX, 2], vec![]] {
        let bytes = bitcode::encode(&raw(groups.clone()));
        assert!(
            bitcode::decode::<CacheKey>(&bytes).is_err(),
            "groups {groups:?}"
        );
    }
}

#[test]
fn key_value_display_escapes_bytes() {
    let key = CacheKey::new(
        "",
        0,
        vec![KeyPart::new("q", Some(&b"caf\xc3\xa9\xff"[..]))],
    );
    assert_eq!(key.to_string(), "q=caf\\xc3\\xa9\\xff");
    let key = CacheKey::new("", 0, vec![part("q", "café")]);
    assert_eq!(key.to_string(), "q=café");
}
