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
//! ```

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
    /// characters is cut between them. A value that is already short enough
    /// stays as it is.
    ///
    /// Useful after hashing to shorten cache keys when full collision
    /// resistance is not needed. For example, `Hash` + `Truncate(16)`
    /// gives a 16-character hex digest.
    Truncate(usize),
}

/// Apply SHA256 hash to value (full 64 hex characters).
pub fn apply_hash(value: &str) -> String {
    hash_bytes(value.as_bytes())
}

/// SHA256 of raw bytes as 64 hex characters.
pub(crate) fn hash_bytes(value: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value);
    let result = hasher.finalize();
    hex::encode(result)
}

/// Apply a single transform to a value.
pub fn apply_single_transform(value: String, transform: &Transform) -> String {
    match transform {
        Transform::Hash => apply_hash(&value),
        Transform::Lowercase => value.to_lowercase(),
        Transform::Uppercase => value.to_uppercase(),
        Transform::Truncate(len) => {
            let mut s = value;
            // The length counts characters: `String::truncate` takes a byte index and
            // panics when it falls inside a multi-byte character.
            if let Some((index, _)) = s.char_indices().nth(*len) {
                s.truncate(index);
            }
            s
        }
    }
}

/// Apply a chain of transforms to a value.
pub fn apply_transform_chain(mut value: String, chain: &[Transform]) -> String {
    for transform in chain {
        value = apply_single_transform(value, transform);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truncate(value: &str, len: usize) -> String {
        apply_single_transform(value.to_owned(), &Transform::Truncate(len))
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
    fn truncate_after_hash_shortens_the_digest() {
        let digest = apply_transform_chain(
            "secret".to_owned(),
            &[Transform::Hash, Transform::Truncate(16)],
        );
        assert_eq!(digest.len(), 16);
        assert!(apply_hash("secret").starts_with(&digest));
    }
}
