//! Cache key types and construction.
//!
//! This module provides types for building and representing cache keys:
//!
//! - [`CacheKey`] - The complete cache key with prefix, version, and parts
//! - [`KeyPart`] - A single key-value component of a cache key
//! - [`KeyValue`] - The bytes of a key part's value
//! - [`KeyParts`] - Builder for accumulating key parts during extraction
//!
//! ## Key Structure
//!
//! Cache keys have three components:
//!
//! 1. **Prefix** - The namespace of the config that built the key
//! 2. **Version** - Numeric version for cache invalidation
//! 3. **Parts** - List of key-value pairs extracted from requests, in groups:
//!    one group per extractor, so the key keeps the boundary between the
//!    contributions of two extractors, empty ones included
//!
//! A part's name is text; its value is bytes ([`KeyValue`]), so a value that is
//! not UTF-8 is kept exactly.
//!
//! ## Format
//!
//! When serialized to string, keys follow this format:
//! `{prefix}:v{version}:key1=value1&key2=value2|key3=value3`
//!
//! - Prefix is omitted if empty
//! - Version is omitted if zero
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

use bitcode::__private::{
    Buffer, Decoder, Encoder, Result, VariantDecoder, VariantEncoder, Vec, View,
};
use bitcode::{Decode, Encode};
use core::num::NonZeroUsize;
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str;
use std::sync::Arc;

/// Inner structure containing the actual cache key data.
/// Wrapped in Arc for cheap cloning.
#[derive(Debug, serde::Serialize)]
struct CacheKeyInner {
    parts: Vec<KeyPart>,
    /// The number of parts in each group, in order; the lengths sum to
    /// `parts.len()`.
    #[serde(serialize_with = "serialize_groups")]
    groups: GroupLens,
    version: u32,
    prefix: SmolStr,
    /// Precalculated size of heap-allocated content: strings over 23 bytes,
    /// values over 22 bytes and the group lengths of more than four groups.
    #[serde(skip)]
    content_size: usize,
}

/// A cache key identifying a cached entry.
///
/// Cache keys are composed of:
/// - A **prefix**: the namespace of the config that built the key (e.g.
///   "users"), so configs that share a backend do not share keys
/// - A **version** number for cache invalidation
/// - A list of **parts** (key-value pairs) extracted from requests, in one
///   group per extractor
///
/// Two keys are equal when their prefix, version, parts and group lengths are
/// equal: `[a, b] + []` and `[a] + [b]` are different keys.
///
/// # Cheap Cloning
///
/// `CacheKey` wraps its data in [`Arc`], making `clone()` an O(1) operation
/// that only increments a reference count. This is important because keys
/// are frequently passed around during cache operations.
///
/// # Example
///
/// ```
/// use hitbox_core::{CacheKey, KeyPart};
///
/// let key = CacheKey::new(
///     "api",
///     1,
///     vec![
///         KeyPart::new("method", Some("GET")),
///         KeyPart::new("path", Some("/users/123")),
///     ],
/// );
///
/// assert_eq!(key.prefix(), "api");
/// assert_eq!(key.version(), 1);
/// assert_eq!(format!("{}", key), "api:v1:method=GET&path=/users/123");
///
/// // The same parts in two groups are another key
/// let grouped = CacheKey::from_groups(
///     "api",
///     1,
///     [
///         vec![KeyPart::new("method", Some("GET"))],
///         vec![KeyPart::new("path", Some("/users/123"))],
///     ],
/// );
/// assert_ne!(grouped, key);
/// assert_eq!(format!("{}", grouped), "api:v1:method=GET|path=/users/123");
/// ```
#[derive(Clone, Debug, serde::Serialize)]
#[serde(into = "CacheKeyInner")]
pub struct CacheKey {
    inner: Arc<CacheKeyInner>,
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        // Fast path: same Arc pointer
        Arc::ptr_eq(&self.inner, &other.inner) || self.inner == other.inner
    }
}

impl Eq for CacheKey {}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

impl From<CacheKey> for CacheKeyInner {
    fn from(key: CacheKey) -> Self {
        // Try to unwrap Arc, or clone if shared
        Arc::try_unwrap(key.inner).unwrap_or_else(|arc| (*arc).clone())
    }
}

// The content size is an estimate derived from the other fields, and it
// depends on how the group lengths were allocated: it takes no part in
// equality or hashing.
impl PartialEq for CacheKeyInner {
    fn eq(&self, other: &Self) -> bool {
        self.parts == other.parts
            && self.groups == other.groups
            && self.version == other.version
            && self.prefix == other.prefix
    }
}

impl Eq for CacheKeyInner {}

impl Hash for CacheKeyInner {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts.hash(state);
        self.groups.hash(state);
        self.version.hash(state);
        self.prefix.hash(state);
    }
}

impl Clone for CacheKeyInner {
    fn clone(&self) -> Self {
        CacheKeyInner {
            parts: self.parts.clone(),
            groups: self.groups.clone(),
            version: self.version,
            prefix: self.prefix.clone(),
            content_size: self.content_size,
        }
    }
}

impl CacheKeyInner {
    fn new(prefix: SmolStr, version: u32, parts: Vec<KeyPart>, groups: GroupLens) -> Self {
        debug_assert_eq!(
            groups.iter().map(|&len| len as usize).sum::<usize>(),
            parts.len(),
            "the group lengths must sum to the number of parts"
        );
        let content_size = Self::calculate_content_size(&prefix, &parts, &groups);
        CacheKeyInner {
            parts,
            groups,
            version,
            prefix,
            content_size,
        }
    }

    /// Calculate the size of heap-allocated content.
    ///
    /// SmolStr stores strings ≤23 bytes inline, [`KeyValue`] stores values
    /// ≤22 bytes inline and up to four group lengths are inline (already
    /// counted in the struct size). Only longer strings and values, and more
    /// group lengths, need additional counting.
    fn calculate_content_size(prefix: &SmolStr, parts: &[KeyPart], groups: &GroupLens) -> usize {
        let heap_size = |len: usize| len.saturating_sub(23);

        heap_size(prefix.len())
            + parts
                .iter()
                .map(|p| heap_size(p.key().len()) + p.value.as_ref().map_or(0, KeyValue::heap_size))
                .sum::<usize>()
            + if groups.spilled() {
                groups.capacity() * std::mem::size_of::<u32>()
            } else {
                0
            }
    }

    /// The parts of each group, in order.
    fn groups(&self) -> impl Iterator<Item = &[KeyPart]> {
        let mut rest = self.parts.as_slice();
        self.groups.iter().map(move |&len| {
            let (group, tail) = rest.split_at(len as usize);
            rest = tail;
            group
        })
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Compact format: prefix:v{version}:key=value&key2=value2|key3=value3
        if !self.inner.prefix.is_empty() {
            write!(f, "{}:", self.inner.prefix)?;
        }
        if self.inner.version > 0 {
            write!(f, "v{}:", self.inner.version)?;
        }
        for (i, group) in self.inner.groups().enumerate() {
            if i > 0 {
                write!(f, "|")?;
            }
            for (j, part) in group.iter().enumerate() {
                if j > 0 {
                    write!(f, "&")?;
                }
                write!(f, "{}", part)?;
            }
        }
        Ok(())
    }
}

impl Encode for CacheKey {
    type Encoder = CacheKeyEncoder;
}

impl<'de> Decode<'de> for CacheKey {
    type Decoder = CacheKeyDecoder<'de>;
}

#[doc(hidden)]
#[derive(Default)]
pub struct CacheKeyEncoder {
    parts: <Vec<KeyPart> as Encode>::Encoder,
    groups: <[u32] as Encode>::Encoder,
    version: <u32 as Encode>::Encoder,
    prefix: <str as Encode>::Encoder,
}

impl Encoder<CacheKey> for CacheKeyEncoder {
    fn encode(&mut self, value: &CacheKey) {
        self.parts.encode(&value.inner.parts);
        self.groups.encode(&value.inner.groups[..]);
        self.version.encode(&value.inner.version);
        self.prefix.encode(value.inner.prefix.as_str());
    }
}

impl Buffer for CacheKeyEncoder {
    fn collect_into(&mut self, out: &mut Vec<u8>) {
        self.parts.collect_into(out);
        self.groups.collect_into(out);
        self.version.collect_into(out);
        self.prefix.collect_into(out);
    }

    fn reserve(&mut self, additional: NonZeroUsize) {
        self.parts.reserve(additional);
        self.groups.reserve(additional);
        self.version.reserve(additional);
        self.prefix.reserve(additional);
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct CacheKeyDecoder<'de> {
    parts: <Vec<KeyPart> as Decode<'de>>::Decoder,
    groups: <Vec<u32> as Decode<'de>>::Decoder,
    version: <u32 as Decode<'de>>::Decoder,
    prefix: <&'de str as Decode<'de>>::Decoder,
}

impl<'de> View<'de> for CacheKeyDecoder<'de> {
    fn populate(&mut self, input: &mut &'de [u8], length: usize) -> Result<()> {
        self.parts.populate(input, length)?;
        self.groups.populate(input, length)?;
        self.version.populate(input, length)?;
        self.prefix.populate(input, length)?;
        Ok(())
    }
}

impl<'de> Decoder<'de, CacheKey> for CacheKeyDecoder<'de> {
    fn decode(&mut self) -> CacheKey {
        let parts: Vec<KeyPart> = self.parts.decode();
        let groups: Vec<u32> = self.groups.decode();
        let version = self.version.decode();
        let prefix_str: &str = self.prefix.decode();
        // Lengths that do not add up can only come from damaged data. The key
        // keeps its parts in one group: it matches no stored key, which is a miss
        let consistent = groups.iter().map(|&len| len as usize).sum::<usize>() == parts.len();
        let groups = if consistent {
            GroupLens::from_slice(&groups)
        } else {
            single_group(parts.len())
        };
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(
                SmolStr::new(prefix_str),
                version,
                parts,
                groups,
            )),
        }
    }
}

/// The number of parts in each group of a key. Up to four groups, which
/// covers most extractor chains, need no allocation.
type GroupLens = SmallVec<[u32; 4]>;

fn serialize_groups<S: serde::Serializer>(
    groups: &GroupLens,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serde::Serialize::serialize(groups.as_slice(), serializer)
}

/// The group lengths of a key whose parts form one group.
fn single_group(len: usize) -> GroupLens {
    let mut groups = GroupLens::new();
    groups.push(group_len(len));
    groups
}

fn group_len(len: usize) -> u32 {
    u32::try_from(len).expect("a group holds fewer than 2^32 key parts")
}

impl CacheKey {
    /// Returns an iterator over the key parts, in order, across all groups.
    pub fn parts(&self) -> impl Iterator<Item = &KeyPart> {
        self.inner.parts.iter()
    }

    /// Returns the parts of each group, in order: one group per extractor.
    pub fn groups(&self) -> impl Iterator<Item = &[KeyPart]> {
        self.inner.groups()
    }

    /// Returns the cache key version number.
    pub fn version(&self) -> u32 {
        self.inner.version
    }

    /// Returns the cache key prefix: the namespace of the config that built it.
    pub fn prefix(&self) -> &str {
        &self.inner.prefix
    }

    /// Returns the estimated memory usage of this cache key in bytes.
    ///
    /// This includes:
    /// - Arc heap allocation (control block + CacheKeyInner)
    /// - Vec heap allocation (KeyPart elements)
    /// - Heap allocations of names over 23 bytes, values over 22 bytes and the
    ///   group lengths of more than four groups
    pub fn memory_size(&self) -> usize {
        use std::mem::size_of;

        // Arc heap allocation: strong count + weak count + data
        let arc_overhead = 2 * size_of::<usize>() + size_of::<CacheKeyInner>();

        // Vec heap allocation: each KeyPart element
        let vec_overhead = self.inner.parts.len() * size_of::<KeyPart>();

        arc_overhead + vec_overhead + self.inner.content_size
    }

    /// Creates a new cache key with the given components. The parts form one
    /// group.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Namespace prefix for the key
    /// * `version` - Version number for cache invalidation
    /// * `parts` - List of key-value parts
    pub fn new(prefix: impl Into<SmolStr>, version: u32, parts: Vec<KeyPart>) -> Self {
        let groups = single_group(parts.len());
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(prefix.into(), version, parts, groups)),
        }
    }

    /// Creates a cache key from groups of parts, one group per extractor.
    ///
    /// An empty group counts: `[[a, b], []]` and `[[a], [b]]` are different keys.
    pub fn from_groups(
        prefix: impl Into<SmolStr>,
        version: u32,
        groups: impl IntoIterator<Item = Vec<KeyPart>>,
    ) -> Self {
        let mut parts = Vec::new();
        let mut lengths = GroupLens::new();
        for mut group in groups {
            lengths.push(group_len(group.len()));
            parts.append(&mut group);
        }
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(prefix.into(), version, parts, lengths)),
        }
    }

    /// Returns this key with the prefix and the version replaced.
    ///
    /// The state machine scopes each key to the namespace and version of the
    /// config that built it, so configs that share a backend do not share keys.
    pub fn scoped(self, prefix: impl Into<SmolStr>, version: u32) -> Self {
        let prefix = prefix.into();
        if self.inner.prefix == prefix && self.inner.version == version {
            return self;
        }
        let inner = CacheKeyInner::from(self);
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(
                prefix,
                version,
                inner.parts,
                inner.groups,
            )),
        }
    }

    /// Creates a simple cache key with a single key-value part.
    ///
    /// The prefix is empty and version is 0.
    pub fn from_str(key: &str, value: &str) -> Self {
        Self::new(SmolStr::default(), 0, vec![KeyPart::new(key, Some(value))])
    }

    /// Creates a cache key from a slice of key-value pairs, in one group.
    ///
    /// The prefix is empty and version is 0.
    pub fn from_slice(parts: &[(&str, Option<&str>)]) -> Self {
        let parts = parts
            .iter()
            .map(|(key, value)| KeyPart::new(key, *value))
            .collect();
        Self::new(SmolStr::default(), 0, parts)
    }
}

/// The value of a key part: bytes, compared and hashed as bytes.
///
/// A value from a request is kept exactly, even when it is not UTF-8. Values of
/// up to 22 bytes are stored inline, without a heap allocation.
///
/// # Examples
///
/// ```
/// use hitbox_core::KeyValue;
///
/// let text = KeyValue::from("GET");
/// assert_eq!(text.as_bytes(), b"GET");
/// assert_eq!(text.as_str(), Some("GET"));
///
/// // Bytes that are not UTF-8 stay as they are
/// let bytes = KeyValue::from(&b"\xff\xfe"[..]);
/// assert_eq!(bytes.as_bytes(), b"\xff\xfe");
/// assert_eq!(bytes.as_str(), None);
/// assert_eq!(bytes.to_string(), "\\xff\\xfe");
/// ```
#[derive(Clone)]
pub struct KeyValue(Repr);

/// The most bytes stored inline: the value then has the size of a `SmolStr`.
const INLINE: usize = 22;

#[derive(Clone)]
enum Repr {
    Inline { len: u8, bytes: [u8; INLINE] },
    Heap(Arc<[u8]>),
}

impl KeyValue {
    /// Returns the bytes of the value.
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Repr::Inline { len, bytes } => &bytes[..usize::from(*len)],
            Repr::Heap(bytes) => bytes,
        }
    }

    /// Returns the value as text, or `None` when it is not UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        str::from_utf8(self.as_bytes()).ok()
    }

    /// Returns the number of bytes.
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    /// Returns `true` for a value of no bytes.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// Bytes on the heap: none for an inline value.
    fn heap_size(&self) -> usize {
        match &self.0 {
            Repr::Inline { .. } => 0,
            Repr::Heap(bytes) => bytes.len(),
        }
    }
}

impl From<&[u8]> for KeyValue {
    fn from(bytes: &[u8]) -> Self {
        if bytes.len() <= INLINE {
            let mut inline = [0; INLINE];
            inline[..bytes.len()].copy_from_slice(bytes);
            KeyValue(Repr::Inline {
                len: bytes.len() as u8,
                bytes: inline,
            })
        } else {
            KeyValue(Repr::Heap(Arc::from(bytes)))
        }
    }
}

impl From<Vec<u8>> for KeyValue {
    fn from(bytes: Vec<u8>) -> Self {
        if bytes.len() <= INLINE {
            KeyValue::from(bytes.as_slice())
        } else {
            KeyValue(Repr::Heap(Arc::from(bytes)))
        }
    }
}

impl From<&Vec<u8>> for KeyValue {
    fn from(bytes: &Vec<u8>) -> Self {
        KeyValue::from(bytes.as_slice())
    }
}

impl<const N: usize> From<&[u8; N]> for KeyValue {
    fn from(bytes: &[u8; N]) -> Self {
        KeyValue::from(&bytes[..])
    }
}

impl From<&str> for KeyValue {
    fn from(text: &str) -> Self {
        KeyValue::from(text.as_bytes())
    }
}

impl From<String> for KeyValue {
    fn from(text: String) -> Self {
        KeyValue::from(text.into_bytes())
    }
}

impl From<&String> for KeyValue {
    fn from(text: &String) -> Self {
        KeyValue::from(text.as_bytes())
    }
}

impl From<&KeyValue> for KeyValue {
    fn from(value: &KeyValue) -> Self {
        value.clone()
    }
}

impl PartialEq for KeyValue {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for KeyValue {}

impl PartialOrd for KeyValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for KeyValue {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for KeyValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl AsRef<[u8]> for KeyValue {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Display for KeyValue {
    /// The text of a UTF-8 value; bytes that are not UTF-8 as `\xNN` escapes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_str() {
            Some(text) => f.write_str(text),
            None => write!(f, "{}", self.as_bytes().escape_ascii()),
        }
    }
}

impl fmt::Debug for KeyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.as_bytes().escape_ascii())
    }
}

impl serde::Serialize for KeyValue {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.as_bytes())
    }
}

impl<'de> serde::Deserialize<'de> for KeyValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct BytesVisitor;

        impl<'de> serde::de::Visitor<'de> for BytesVisitor {
            type Value = KeyValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the bytes of a key value")
            }

            fn visit_bytes<E: serde::de::Error>(
                self,
                bytes: &[u8],
            ) -> std::result::Result<KeyValue, E> {
                Ok(KeyValue::from(bytes))
            }

            fn visit_str<E: serde::de::Error>(
                self,
                text: &str,
            ) -> std::result::Result<KeyValue, E> {
                Ok(KeyValue::from(text))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<KeyValue, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(KeyValue::from(bytes))
            }
        }

        deserializer.deserialize_bytes(BytesVisitor)
    }
}

/// A single component of a cache key.
///
/// Each part represents a key-value pair extracted from a request.
/// The value is optional - some parts may be key-only (flags). The name is
/// text; the value is bytes ([`KeyValue`]).
///
/// # String Optimization
///
/// Names use [`SmolStr`], which stores small strings (≤23 bytes) inline without
/// heap allocation; values store up to 22 bytes inline the same way. This is
/// efficient for typical cache key components like "method", "path", "GET".
///
/// # Example
///
/// ```
/// use hitbox_core::KeyPart;
///
/// // Key with value
/// let method = KeyPart::new("method", Some("GET"));
/// assert_eq!(method.key(), "method");
/// assert_eq!(method.value(), Some(&b"GET"[..]));
/// assert_eq!(method.value_str(), Some("GET"));
///
/// // Key without value (flag)
/// let flag = KeyPart::new("cached", None::<&str>);
/// assert_eq!(flag.key(), "cached");
/// assert_eq!(flag.value(), None);
///
/// // A value that is not UTF-8
/// let raw = KeyPart::new("q", Some(&b"\xff"[..]));
/// assert_eq!(raw.value(), Some(&b"\xff"[..]));
/// assert_eq!(raw.value_str(), None);
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct KeyPart {
    key: SmolStr,
    value: Option<KeyValue>,
}

impl fmt::Display for KeyPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.key)?;
        if let Some(ref value) = self.value {
            write!(f, "={}", value)?;
        }
        Ok(())
    }
}

impl Encode for KeyPart {
    type Encoder = KeyPartEncoder;
}

impl<'de> Decode<'de> for KeyPart {
    type Decoder = KeyPartDecoder<'de>;
}

#[doc(hidden)]
#[derive(Default)]
pub struct KeyPartEncoder {
    key: <str as Encode>::Encoder,
    // Manual Option encoding: variant (0=None, 1=Some) + value
    value_variant: VariantEncoder<2>,
    value_bytes: <[u8] as Encode>::Encoder,
}

impl Encoder<KeyPart> for KeyPartEncoder {
    fn encode(&mut self, value: &KeyPart) {
        self.key.encode(value.key.as_str());
        // Manually encode Option<KeyValue> as variant + bytes
        self.value_variant.encode(&(value.value.is_some() as u8));
        if let Some(ref v) = value.value {
            self.value_bytes.reserve(NonZeroUsize::MIN);
            self.value_bytes.encode(v.as_bytes());
        }
    }
}

impl Buffer for KeyPartEncoder {
    fn collect_into(&mut self, out: &mut Vec<u8>) {
        self.key.collect_into(out);
        self.value_variant.collect_into(out);
        self.value_bytes.collect_into(out);
    }

    fn reserve(&mut self, additional: NonZeroUsize) {
        self.key.reserve(additional);
        self.value_variant.reserve(additional);
        // Don't reserve for value_bytes - we don't know how many are Some
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct KeyPartDecoder<'de> {
    key: <&'de str as Decode<'de>>::Decoder,
    value_variant: VariantDecoder<'de, 2, false>,
    value_bytes: <Vec<u8> as Decode<'de>>::Decoder,
}

impl<'de> View<'de> for KeyPartDecoder<'de> {
    fn populate(&mut self, input: &mut &'de [u8], length: usize) -> Result<()> {
        self.key.populate(input, length)?;
        self.value_variant.populate(input, length)?;
        // Get the count of Some values from variant decoder
        let some_count = self.value_variant.length(1);
        self.value_bytes.populate(input, some_count)?;
        Ok(())
    }
}

impl<'de> Decoder<'de, KeyPart> for KeyPartDecoder<'de> {
    fn decode(&mut self) -> KeyPart {
        let key_str: &str = self.key.decode();
        let value = if self.value_variant.decode() != 0 {
            let value_bytes: Vec<u8> = self.value_bytes.decode();
            Some(KeyValue::from(value_bytes))
        } else {
            None
        };
        KeyPart {
            key: SmolStr::new(key_str),
            value,
        }
    }
}

impl KeyPart {
    /// Creates a new key part.
    ///
    /// # Arguments
    ///
    /// * `key` - The key name
    /// * `value` - Optional value associated with the key: text or bytes
    pub fn new<K: AsRef<str>, V: Into<KeyValue>>(key: K, value: Option<V>) -> Self {
        KeyPart {
            key: SmolStr::new(key),
            value: value.map(Into::into),
        }
    }

    /// Returns the key name.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the bytes of the optional value.
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_ref().map(KeyValue::as_bytes)
    }

    /// Returns the value as text: `None` when there is no value or when it is
    /// not UTF-8.
    pub fn value_str(&self) -> Option<&str> {
        self.value.as_ref().and_then(KeyValue::as_str)
    }

    /// Returns the optional value.
    pub fn key_value(&self) -> Option<&KeyValue> {
        self.value.as_ref()
    }

    /// Returns a new `KeyPart` with the key replaced, keeping the value.
    pub fn with_key(self, key: impl AsRef<str>) -> Self {
        KeyPart {
            key: SmolStr::new(key),
            ..self
        }
    }

    /// Returns a new `KeyPart` with the key prefixed by `prefix.`.
    ///
    /// For example, `KeyPart("id", "42").prefixed("user")` produces `KeyPart("user.id", "42")`.
    pub fn prefixed(self, prefix: impl AsRef<str>) -> Self {
        KeyPart {
            key: SmolStr::new(format!("{}.{}", prefix.as_ref(), self.key)),
            ..self
        }
    }
}

/// Builder for accumulating cache key parts during extraction.
///
/// `KeyParts` carries both the subject being processed and the accumulated
/// key parts. This allows extractors to be chained while building up the
/// complete cache key.
///
/// # Groups
///
/// Each extractor adds its contribution as **one group**, with one call to
/// [`extend`](Self::extend) (or [`push`](Self::push) for a single part). The key
/// keeps the boundary between groups, so a chain of a header extractor and a
/// query extractor gives `[x=json, x=xml] + []` and `[x=json] + [x=xml]` different
/// keys. An extractor that adds several parts must add them with one `extend`:
/// one `push` per part would make one group per part, and a varying number of
/// such groups could again run into the next extractor's.
///
/// # Type Parameter
///
/// * `T` - The subject type (usually a request type)
///
/// # Usage
///
/// Extractors receive a `KeyParts<T>`, add their parts, and return it for
/// the next extractor in the chain. Finally, `into_cache_key()` is called
/// to produce the final [`CacheKey`].
#[derive(Debug)]
pub struct KeyParts<T: Sized> {
    subject: T,
    parts: Vec<KeyPart>,
    groups: GroupLens,
}

impl<T> KeyParts<T> {
    /// Creates a new `KeyParts` wrapping the given subject.
    pub fn new(subject: T) -> Self {
        KeyParts {
            subject,
            parts: Vec::new(),
            groups: GroupLens::new(),
        }
    }

    /// Adds a group of one key part: the contribution of an extractor that
    /// always adds exactly one part.
    pub fn push(&mut self, part: KeyPart) {
        self.parts.push(part);
        self.groups.push(1);
    }

    /// Adds the contribution of one extractor as one group, which may be empty.
    pub fn extend(&mut self, parts: impl IntoIterator<Item = KeyPart>) {
        let before = self.parts.len();
        self.parts.extend(parts);
        self.groups.push(group_len(self.parts.len() - before));
    }

    /// Consumes the builder and returns the subject with its cache key.
    ///
    /// The returned cache key has an empty prefix and version 0; the state
    /// machine scopes it to its config with [`CacheKey::scoped`].
    pub fn into_cache_key(self) -> (T, CacheKey) {
        (
            self.subject,
            CacheKey {
                inner: Arc::new(CacheKeyInner::new(
                    SmolStr::default(),
                    0,
                    self.parts,
                    self.groups,
                )),
            },
        )
    }
}

#[cfg(test)]
mod tests {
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
        let groups = |n: usize| {
            CacheKey::from_groups("", 0, (0..n).map(|i| vec![part("p", &i.to_string())]))
        };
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
    fn scoped_replaces_prefix_and_version() {
        let key = CacheKey::from_groups("", 0, [vec![part("id", "5")]]);
        let users = key.clone().scoped("users", 2);
        let orders = key.clone().scoped("orders", 2);
        assert_ne!(users, orders);
        assert_ne!(users, key.clone().scoped("users", 3));
        assert_eq!(users.prefix(), "users");
        assert_eq!(users.version(), 2);
        assert_eq!(users.to_string(), "users:v2:id=5");
        assert_eq!(users.groups().count(), 1);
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
        let key = CacheKey::from_groups(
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
        );
        let bytes = bitcode::encode(&key);
        let decoded: CacheKey = bitcode::decode(&bytes).unwrap();
        assert_eq!(decoded, key);
        assert_eq!(decoded.memory_size(), key.memory_size());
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
}
