//! Cache key types and construction.
//!
//! This module provides types for building and representing cache keys:
//!
//! - [`CacheKey`] - The complete cache key with prefix, version, and parts
//! - [`KeyScope`] - The config that scopes a key
//! - [`KeyKind`] - What a key addresses: a cached response or a tag timestamp
//! - [`KeyPart`] - A single key-value component of a cache key
//! - [`KeyValue`] - The bytes of a key part's value
//! - [`KeyParts`] - Builder for accumulating key parts during extraction
//!
//! ## Key Structure
//!
//! Cache keys have these components:
//!
//! 1. **Prefix** and **version** - Set by the request that built the key (a
//!    custom [`CacheableRequest`](crate::CacheableRequest) can use them, for
//!    example for a tenant); empty and 0 for keys built from extractors
//! 2. **Scope** and **scope version** - The config that built the key
//!    ([`KeyScope`]), set by the state machine; configs that share a backend
//!    keep their keys apart by it, without changing the prefix of the request
//! 3. **Parts** - List of key-value pairs extracted from requests, in groups:
//!    one group per extractor, so the key keeps the boundary between the
//!    contributions of two extractors, empty ones included
//! 4. **Kind** - What the key addresses ([`KeyKind`]): a cached response, or
//!    the invalidation timestamp of a tag, so neither can overwrite the other
//!
//! A part's name is text; its value is bytes ([`KeyValue`]), so a value that is
//! not UTF-8 is kept exactly.
//!
//! ## Format
//!
//! When serialized to string, keys follow this format:
//! `{scope}@v{scope version}/{prefix}:v{version}:key1=value1&key2=value2|key3=value3`
//!
//! - The scope is a name or `#` and a position, omitted without a scope
//! - Prefix is omitted if empty
//! - Versions are omitted if zero
//! - A tag key starts with `[tag] `
//! - `|` separates groups, `&` the parts of one group
//! - A value that is not UTF-8 is shown with escapes, such as `\xff`
//!
//! ```
//! use hitbox_core::{CacheKey, KeyPart};
//!
//! // Full format: prefix + version + parts
//! let key = CacheKey::new("api", 1, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "api:v1:id=42");
//!
//! // No prefix
//! let key = CacheKey::new("", 2, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "v2:id=42");
//!
//! // No version (v0)
//! let key = CacheKey::new("cache", 0, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "cache:id=42");
//!
//! // No prefix, no version
//! let key = CacheKey::new("", 0, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "id=42");
//!
//! // KeyPart with None value (key only, no value)
//! let key = CacheKey::new("", 0, vec![KeyPart::new("flag", None::<&str>)]);
//! assert_eq!(format!("{}", key), "flag");
//!
//! // Mixed: Some and None values
//! let key = CacheKey::new("api", 1, vec![
//!     KeyPart::new("method", Some("GET")),
//!     KeyPart::new("cached", None::<&str>),
//! ]);
//! assert_eq!(format!("{}", key), "api:v1:method=GET&cached");
//! ```
//!
//! ## Performance
//!
//! [`CacheKey`] uses `Arc` internally for cheap cloning - copying a key
//! only increments a reference count rather than cloning all parts.
//!
//! [`KeyPart`] names use [`SmolStr`] for small string optimization: short
//! strings (≤23 bytes) are stored inline without heap allocation.
//! [`KeyValue`] stores up to 22 bytes inline the same way.
//!
//! [`SmolStr`]: smol_str::SmolStr

mod cache_key;
mod codec;
mod part;
mod scope;
#[cfg(test)]
mod tests;
mod value;

pub use cache_key::CacheKey;
#[doc(hidden)]
pub use codec::{CacheKeyDecoder, CacheKeyEncoder, KeyPartDecoder, KeyPartEncoder};
pub use part::{KeyPart, KeyParts};
pub use scope::{KeyKind, KeyScope};
pub use value::KeyValue;
