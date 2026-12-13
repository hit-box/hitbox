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
//! assert_eq!(Transform::Lowercase.apply("Rust".to_owned()), "rust");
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

impl Transform {
    /// Applies this transform to a value.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::extractors::transform::Transform;
    ///
    /// assert_eq!(Transform::Uppercase.apply("get".to_owned()), "GET");
    /// assert_eq!(Transform::Truncate(2).apply("héllo".to_owned()), "hé");
    /// assert_eq!(Transform::Hash.apply("secret".to_owned()).len(), 64);
    /// ```
    pub fn apply(&self, value: String) -> String {
        match self {
            Transform::Hash => hash_bytes(value.as_bytes()),
            Transform::Lowercase => value.to_lowercase(),
            Transform::Uppercase => value.to_uppercase(),
            Transform::Truncate(len) => {
                let mut value = value;
                // The length counts characters: `String::truncate` takes a byte index and
                // panics when it falls inside a multi-byte character.
                if let Some((index, _)) = value.char_indices().nth(*len) {
                    value.truncate(index);
                }
                value
            }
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
pub(crate) fn apply_transform_chain(value: String, chain: &[Transform]) -> String {
    chain
        .iter()
        .fold(value, |value, transform| transform.apply(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truncate(value: &str, len: usize) -> String {
        Transform::Truncate(len).apply(value.to_owned())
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
        assert!(
            Transform::Hash
                .apply("secret".to_owned())
                .starts_with(&digest)
        );
    }

    #[test]
    fn chain_applies_the_transforms_in_order() {
        let value = "MiXeD".to_owned();
        assert_eq!(
            apply_transform_chain(
                value.clone(),
                &[Transform::Lowercase, Transform::Truncate(3)]
            ),
            "mix"
        );
        assert_eq!(apply_transform_chain(value.clone(), &[]), value);
        // The hash of the lowercase text, not the lowercase of the hash
        assert_eq!(
            apply_transform_chain(value.clone(), &[Transform::Lowercase, Transform::Hash]),
            hash_bytes(b"mixed")
        );
    }
}
