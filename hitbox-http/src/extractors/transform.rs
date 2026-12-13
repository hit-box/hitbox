//! Shared value transformations for extractors.
//!
//! Transforms modify extracted values before they become part of the cache key.
//! They can be chained to apply multiple transformations in sequence.
//!
//! # Examples
//!
//! ```
//! use hitbox_http::extractors::transform::Transform;
//!
//! // Hash sensitive values to avoid storing them in cache keys
//! let transforms = vec![Transform::Hash];
//!
//! // Normalize case for case-insensitive matching
//! let transforms = vec![Transform::Lowercase];
//!
//! // Hash and truncate to 16 hex characters
//! let transforms = vec![Transform::Hash, Transform::Truncate(16)];
//!
//! // Apply one transform to a value
//! assert_eq!(Transform::Lowercase.apply("Rust".into()).as_str(), Some("rust"));
//! ```

use hitbox::KeyValue;
use sha2::{Digest, Sha256};

/// Transforms extracted values before they become cache key parts.
///
/// Multiple transforms can be chained and are applied in order.
#[derive(Debug, Clone, Copy)]
pub enum Transform {
    /// Full SHA256 hash (64 hex characters).
    ///
    /// Useful for hashing sensitive values (API keys, tokens) to avoid
    /// storing them directly in cache keys while still differentiating requests.
    Hash,
    /// Convert to lowercase.
    ///
    /// Useful for case-insensitive cache key matching.
    Lowercase,
    /// Convert to uppercase.
    Uppercase,
    /// Truncate to the given number of characters.
    ///
    /// The length counts characters, not bytes, so a value with multi-byte
    /// characters is cut between them; a value that is not UTF-8 counts bytes.
    /// A value that is already short enough stays as it is.
    ///
    /// Useful after hashing to shorten cache keys when full collision
    /// resistance is not needed. For example, `Hash` + `Truncate(16)`
    /// gives a 16-character hex digest.
    Truncate(usize),
}

impl Transform {
    /// Applies this transform to a key value.
    ///
    /// A UTF-8 value is treated as text. A value that is not UTF-8 is treated as
    /// bytes: the case transforms change ASCII letters only, and `Truncate`
    /// counts bytes. `Hash` hashes the bytes either way.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::extractors::transform::Transform;
    ///
    /// assert_eq!(Transform::Uppercase.apply("get".into()).as_str(), Some("GET"));
    /// assert_eq!(Transform::Truncate(2).apply("héllo".into()).as_str(), Some("hé"));
    /// assert_eq!(Transform::Hash.apply("secret".into()).len(), 64);
    /// ```
    pub fn apply(&self, value: KeyValue) -> KeyValue {
        match (self, value.as_str()) {
            (Transform::Hash, _) => KeyValue::from(hash_bytes(value.as_bytes())),
            (Transform::Lowercase, Some(text)) => KeyValue::from(text.to_lowercase()),
            (Transform::Lowercase, None) => KeyValue::from(value.as_bytes().to_ascii_lowercase()),
            (Transform::Uppercase, Some(text)) => KeyValue::from(text.to_uppercase()),
            (Transform::Uppercase, None) => KeyValue::from(value.as_bytes().to_ascii_uppercase()),
            // The length counts characters: a byte index could fall inside a
            // multi-byte character
            (Transform::Truncate(len), Some(text)) => match text.char_indices().nth(*len) {
                Some((index, _)) => KeyValue::from(&text[..index]),
                None => value,
            },
            (Transform::Truncate(len), None) if value.len() > *len => {
                KeyValue::from(&value.as_bytes()[..*len])
            }
            (Transform::Truncate(_), None) => value,
        }
    }
}

/// SHA256 of raw bytes as 64 hex characters.
pub(crate) fn hash_bytes(value: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value);
    let result = hasher.finalize();
    hex::encode(result)
}

/// Applies each transform of `chain` in order.
pub(crate) fn apply_transform_chain(value: KeyValue, chain: &[Transform]) -> KeyValue {
    chain
        .iter()
        .fold(value, |value, transform| transform.apply(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truncate(value: &str, len: usize) -> String {
        let truncated = Transform::Truncate(len).apply(value.into());
        truncated.as_str().unwrap().to_owned()
    }

    fn text(value: KeyValue) -> String {
        value.as_str().unwrap().to_owned()
    }

    #[test]
    fn truncate_keeps_the_first_characters() {
        assert_eq!(truncate("abcdef", 3), "abc");
    }

    #[test]
    fn truncate_leaves_a_shorter_value_as_is() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abc", 10), "abc");
        assert_eq!(truncate("", 4), "");
    }

    #[test]
    fn truncate_to_zero_gives_an_empty_value() {
        assert_eq!(truncate("abc", 0), "");
    }

    /// A length that falls inside a multi-byte character must not panic: the length
    /// counts characters, not bytes.
    #[test]
    fn truncate_counts_characters_of_a_multi_byte_value() {
        // "я" and "б" are two bytes each, "€" is three, "🦀" is four
        assert_eq!(truncate("яб", 1), "я");
        assert_eq!(truncate("a€b", 2), "a€");
        assert_eq!(truncate("🦀🦀🦀", 2), "🦀🦀");
        assert_eq!(truncate("яб", 2), "яб");
    }

    #[test]
    fn transforms_treat_a_value_that_is_not_utf8_as_bytes() {
        let bytes = KeyValue::from(&b"AbC\xff\xfe"[..]);
        assert_eq!(
            Transform::Lowercase.apply(bytes.clone()).as_bytes(),
            b"abc\xff\xfe"
        );
        assert_eq!(
            Transform::Uppercase.apply(bytes.clone()).as_bytes(),
            b"ABC\xff\xfe"
        );
        assert_eq!(
            Transform::Truncate(4).apply(bytes.clone()).as_bytes(),
            b"AbC\xff"
        );
        assert_eq!(Transform::Truncate(9).apply(bytes.clone()), bytes);
        // The hash covers the bytes: values that differ in a byte differ
        assert_ne!(
            Transform::Hash.apply(KeyValue::from(&b"\xff"[..])),
            Transform::Hash.apply(KeyValue::from(&b"\xfe"[..]))
        );
    }

    #[test]
    fn truncate_after_hash_shortens_the_digest() {
        let digest = text(apply_transform_chain(
            "secret".into(),
            &[Transform::Hash, Transform::Truncate(16)],
        ));
        assert_eq!(digest.len(), 16);
        assert!(text(Transform::Hash.apply("secret".into())).starts_with(&digest));
    }

    #[test]
    fn chain_applies_the_transforms_in_order() {
        assert_eq!(
            text(apply_transform_chain(
                "MiXeD".into(),
                &[Transform::Lowercase, Transform::Truncate(3)]
            )),
            "mix"
        );
        assert_eq!(text(apply_transform_chain("MiXeD".into(), &[])), "MiXeD");
        // The hash of the lowercase text, not the lowercase of the hash
        assert_eq!(
            text(apply_transform_chain(
                "MiXeD".into(),
                &[Transform::Lowercase, Transform::Hash]
            )),
            hash_bytes(b"mixed")
        );
    }
}
